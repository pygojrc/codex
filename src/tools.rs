use crate::client::{Client, Room, field, file_id, opaque};
use crate::files::{Input, MAX};
use anyhow::{Context, Result, bail, ensure};
use reqwest::Method;
use serde::Deserialize;
use serde_json::{Value as V, json};
use tokio::time::{Duration, sleep, timeout};
use uuid::Uuid;

const TOOLS: &[(&str, &str, &[&str], &[&str])] = &[
    ("dot_list", "List available Dots", &[], &[]),
    (
        "dot_info",
        "Open a Dot and inspect its room and read receipts",
        &["dot_id"],
        &[],
    ),
    (
        "dot_history",
        "Read one 20-message page. Choose before or after, optionally filter by thread.",
        &["dot_id", "before", "after", "reply_root_message_id"],
        &[],
    ),
    (
        "dot_send",
        "Send text and/or attachments. Optional reply_to and wait_seconds. Reuse request_id and identical attachment IDs for a retry.",
        &[
            "dot_id",
            "text",
            "files",
            "file_ids",
            "reply_to",
            "request_id",
            "wait_seconds",
        ],
        &[],
    ),
    (
        "dot_wait",
        "Poll for Dot messages after a message ID. Default 30 seconds.",
        &["dot_id", "after", "wait_seconds"],
        &["after"],
    ),
    (
        "dot_upload",
        "Upload one file for use with dot_send in the same room. Ordinary files depend on backend support.",
        &["dot_id", "file"],
        &["file"],
    ),
    (
        "dot_download",
        "Download a room attachment as Base64",
        &["dot_id", "file_id"],
        &["file_id"],
    ),
    (
        "dot_react",
        "Set reaction or omit emoji to remove it",
        &["dot_id", "message_id", "emoji"],
        &["message_id"],
    ),
    (
        "dot_read",
        "Mark read through an RFC3339 timestamp from history",
        &["dot_id", "last_read_at"],
        &["last_read_at"],
    ),
    ("dot_typing", "Send a typing heartbeat", &["dot_id"], &[]),
];

fn schema(k: &str) -> V {
    match k {
        "file" => {
            json!({"type":"object","properties":{"name":{"type":"string","description":"Filename only, relative to DOT_UPLOAD_DIR if base64 omitted"},"base64":{"type":"string","description":"Standard Base64 file bytes"}},"required":["name"],"additionalProperties":false})
        }
        "files" => json!({"type":"array","items":schema("file"),"maxItems":10}),
        "file_ids" => json!({"type":"array","items":{"type":"string"},"maxItems":10}),
        "wait_seconds" => json!({"type":"integer","minimum":0,"maximum":120}),
        "request_id" => json!({"type":"string","format":"uuid"}),
        "dot_id" => {
            json!({"type":"string","description":"Omit for primary. Explicit shared Dot opens its DM."})
        }
        _ => json!({"type":"string"}),
    }
}
pub fn list() -> V {
    let items:Vec<_>=TOOLS.iter().map(|(name,desc,keys,required)|{
        let mut props=json!({});
        for k in *keys{props[*k]=schema(k);}
        json!({"name":name,"description":desc,"inputSchema":{"type":"object","properties":props,"required":required,"additionalProperties":false}})
    }).collect();
    json!({"tools":items})
}
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Args {
    dot_id: Option<String>,
    text: String,
    before: Option<String>,
    after: Option<String>,
    reply_root_message_id: Option<String>,
    reply_to: Option<String>,
    request_id: Option<Uuid>,
    files: Vec<Input>,
    file_ids: Vec<String>,
    file: Option<Input>,
    file_id: String,
    message_id: String,
    emoji: Option<String>,
    last_read_at: String,
    wait_seconds: Option<u64>,
}
fn parse(name: &str, args: V) -> Result<Args> {
    let (_, _, keys, required) = TOOLS.iter().find(|t| t.0 == name).context("Unknown tool")?;
    let obj = args.as_object().context("Expected arguments object")?;
    ensure!(
        obj.iter()
            .all(|(k, v)| keys.contains(&k.as_str()) && !v.is_null())
            && required.iter().all(|k| obj.contains_key(*k)),
        "Invalid tool arguments"
    );
    let a: Args = serde_json::from_value(args)
        .map_err(|_| anyhow::anyhow!("Invalid argument type or value"))?;
    ensure!(
        a.wait_seconds.unwrap_or_default() <= 120,
        "wait_seconds must be 0..120"
    );
    Ok(a)
}
impl Client {
    async fn wait(&self, room: &Room, after: &str, secs: u64) -> Result<V> {
        ensure!(!after.is_empty(), "Missing after");
        let poll = async {
            let mut cursor = after.to_string();
            loop {
                let mut page = self.history(room, None, Some(&cursor), None).await?;
                let items = page["items"].as_array_mut().unwrap();
                if let Some(last) = items.last() {
                    cursor = field(last, "id")?.to_owned();
                }
                items.retain(|m| m["sender"] == "dot" && m["id"] != after);
                if !items.is_empty() {
                    return Ok(json!({"items":items,"timed_out":false}));
                }
                sleep(Duration::from_millis(1500)).await;
            }
        };
        match timeout(Duration::from_secs(secs), poll).await {
            Ok(v) => v,
            Err(_) => Ok(json!({"items":[],"timed_out":true})),
        }
    }

    pub async fn call(&self, name: &str, args: V) -> Result<V> {
        let a = parse(name, args)?;
        if name == "dot_list" {
            return self.list().await;
        }
        let room = self.room(a.dot_id.as_deref()).await?;
        self.perform(name, a, room).await
    }

    pub async fn in_room(&self, name: &str, args: V, room: &Room) -> Result<V> {
        let a = parse(name, args)?;
        ensure!(
            a.dot_id.is_none(),
            "Cannot redirect a connected TUI operation"
        );
        self.perform(name, a, self.recheck_room(room).await?).await
    }

    async fn perform(&self, name: &str, a: Args, room: Room) -> Result<V> {
        match name {
            "dot_info" => Ok(room.info),
            "dot_history" => {
                self.history(
                    &room,
                    a.before.as_deref(),
                    a.after.as_deref(),
                    a.reply_root_message_id.as_deref(),
                )
                .await
            }
            "dot_wait" => {
                self.wait(
                    &room,
                    a.after.as_deref().context("Missing after")?,
                    a.wait_seconds.unwrap_or(30),
                )
                .await
            }
            "dot_download" => self.download(&room, &a.file_id).await,
            "dot_upload" => {
                let (part, _) = a.file.context("Missing file")?.load(self)?;
                Ok(json!({"file_id":self.upload(&room,part).await?,"dot_id":room.info["id"]}))
            }
            "dot_send" => {
                let mut ids = a.file_ids;
                let count = ids.len() + a.files.len();
                ensure!(
                    count <= 10 && (!a.text.trim().is_empty() || count > 0),
                    "Supply text or attachments, at most 10"
                );
                for item in &ids {
                    file_id(item)?;
                }
                if let Some(parent) = &a.reply_to {
                    opaque(parent, "reply_to")?;
                }
                let mut total = 0;
                let mut parts = Vec::new();
                for file in a.files {
                    let (part, n) = file.load(self)?;
                    total += n;
                    ensure!(total <= MAX, "Combined attachments exceed 20 MiB");
                    parts.push(part);
                }
                for part in parts {
                    ids.push(self.upload(&room, part).await.with_context(|| {
                        format!("Upload failed, not sent. Completed IDs: {ids:?}")
                    })?);
                }
                let req = a.request_id.unwrap_or_else(Uuid::new_v4);
                let sent = self
                    .send(&room, &a.text, &ids, a.reply_to.as_deref(), req)
                    .await?;
                let mut result = json!({"sent":sent,"request_id":req,"file_ids":ids,"replies":[]});
                if let Some(seconds) = a.wait_seconds.filter(|s| *s > 0) {
                    match self.wait(&room, field(&sent, "id")?, seconds).await {
                        Ok(v) => {
                            result["replies"] = v["items"].clone();
                            result["timed_out"] = v["timed_out"].clone();
                        }
                        Err(e) => result["wait_error"] = json!(e.to_string()),
                    }
                }
                Ok(result)
            }
            "dot_react" => {
                let segments = [
                    "messaging",
                    "rooms",
                    field(&room.info, "room_id")?,
                    "messages",
                    opaque(&a.message_id, "message_id")?,
                    "reactions",
                ];
                let r = if let Some(emoji) = a.emoji {
                    ensure!(
                        !emoji.trim().is_empty() && emoji.len() <= 128,
                        "Invalid emoji"
                    );
                    self.segments(Method::POST, &segments)?
                        .json(&json!({"reaction":emoji}))
                } else {
                    self.segments(Method::DELETE, &segments)?
                };
                self.json(r).await?;
                Ok(json!({"ok":true}))
            }
            "dot_read" => {
                time::OffsetDateTime::parse(
                    &a.last_read_at,
                    &time::format_description::well_known::Rfc3339,
                )?;
                self.json(
                    self.req(Method::POST, &format!("{}/read", room.path))
                        .json(&json!({"last_read_at":a.last_read_at})),
                )
                .await?;
                Ok(json!({"ok":true}))
            }
            "dot_typing" => {
                self.json(self.req(Method::POST, &format!("{}/responding_heartbeat", room.path)))
                    .await?;
                Ok(json!({"ok":true}))
            }
            _ => bail!("Unknown tool"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn strict_args() {
        assert!(parse("dot_send", json!({"text":"abc","extra":1})).is_err());
        assert!(parse("dot_wait", json!({})).is_err());
        assert!(parse("dot_wait", json!({"after":"x","wait_seconds":121})).is_err());
        assert!(parse("dot_history", json!({})).is_ok());
    }
}

#[test]
fn help_matches_tools_and_examples() {
    let help = include_str!("../docs/dot-server.txt");
    for (tool, _, params, _) in TOOLS {
        let start = format!("  {tool} ");
        let section = help
            .split_once(&start)
            .expect("missing tool in help")
            .1
            .split("\n  dot_")
            .next()
            .unwrap();
        for param in *params {
            assert!(
                section.contains(param) || *param == "dot_id",
                "undocumented {tool}.{param}"
            );
        }
        let mut examples = 0;
        for example in section.lines().filter_map(|l| l.strip_prefix("    {")) {
            let value = serde_json::from_str(&format!("{{{example}")).unwrap();
            parse(tool, value).unwrap();
            examples += 1;
        }
        assert!(examples > 0, "no example for {tool}");
    }
}
