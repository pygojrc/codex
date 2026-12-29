//! Dot transport adapted from OpenAI Codex tui/src/dot/transport{,/catalog}.rs.
//! The upstream service validates credentials. Local hints only bind the client
//! to the same account, room and participant across successive operations.
mod login;
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use reqwest::{Client as Http, Method, RequestBuilder, Response};
use serde_json::{Value as V, json};
use std::{collections::HashSet, env, time::Duration};
use tokio::sync::OnceCell;
use uuid::Uuid;

const API: &str = "https://chatgpt.com/backend-api";
const LIMIT: usize = 8 * 1024 * 1024;

pub struct Client {
    pub http: Http,
    pub base: String,
    login: Option<Login>,
    viewer: OnceCell<String>,
    pub uploads: Option<std::path::PathBuf>,
}

struct Login {
    file: Option<std::path::PathBuf>,
    token: String,
    account: String,
    user: String,
    workspace_user: Option<String>,
}

pub struct Room {
    pub path: String,
    pub info: V,
    pub bot: String,
    pub viewer: String,
}

pub fn file_id(s: &str) -> Result<&str> {
    ensure!(
        !s.is_empty()
            && s.len() <= 256
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)),
        "Invalid attachment file_id"
    );
    Ok(s)
}
// Dot and message IDs are opaque. Encode them only where they become URL segments.
pub fn opaque<'a>(value: &'a str, kind: &str) -> Result<&'a str> {
    ensure!(
        !value.trim().is_empty()
            && !matches!(value, "." | "..")
            && !value.chars().any(char::is_control),
        "Invalid {kind}"
    );
    Ok(value)
}

fn endpoint(base: &str, segments: &[&str]) -> Result<reqwest::Url> {
    let mut url = reqwest::Url::parse(base)?;
    url.path_segments_mut()
        .map_err(|_| anyhow::anyhow!("Invalid Dot API base"))?
        .pop_if_empty()
        .extend(segments);
    Ok(url)
}

pub fn field<'a>(v: &'a V, key: &str) -> Result<&'a str> {
    v[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .with_context(|| format!("Missing {key}"))
}

impl Login {
    fn parse(token: String) -> Result<Self> {
        let payload = token
            .split('.')
            .nth(1)
            .context("Expected a Dot access token")?;
        let data: V = serde_json::from_slice(
            &URL_SAFE_NO_PAD
                .decode(payload)
                .context("Invalid access token")?,
        )?;
        let claims = &data["https://api.openai.com/auth"];
        ensure!(
            claims["chatgpt_account_is_fedramp"] != true,
            "Unsupported account"
        );
        let user = field(claims, "chatgpt_user_id")
            .or_else(|_| field(claims, "user_id"))?
            .to_owned();
        let account = field(claims, "chatgpt_account_id")?.to_owned();
        let workspace_user = claims["chatgpt_account_user_id"]
            .as_str()
            .map(str::to_owned);
        Ok(Self {
            file: None,
            token,
            account,
            user,
            workspace_user,
        })
    }
    fn viewer(&self, data: &V) -> Result<String> {
        let all = &data["accounts"];
        let entry = if let Some(list) = all.as_array() {
            let mut iter = list.iter().filter(|x| x["id"] == self.account);
            let account = iter.next().context("Account missing")?;
            ensure!(iter.next().is_none(), "Ambiguous account");
            account
        } else {
            let order = data["account_ordering"]
                .as_array()
                .context("Missing account ordering")?;
            let names: HashSet<_> = order.iter().filter_map(V::as_str).collect();
            ensure!(
                names.len() == order.len()
                    && names
                        .iter()
                        .all(|n| *n != "default" && all[*n]["account"]["account_id"] == *n)
                    && all
                        .as_object()
                        .context("Invalid inventory")?
                        .iter()
                        .all(|(k, v)| v["account"]["account_id"]
                            .as_str()
                            .is_some_and(|n| (k == "default" || k == n) && names.contains(n))),
                "Incomplete account inventory"
            );
            &all[&self.account]
        };
        let a = entry.get("account").unwrap_or(entry);
        ensure!(
            entry["can_access_with_session"] != false
                && a["is_deactivated"] != true
                && a["is_fedramp_compliant_workspace"] != true
                && a["workspace_backend_origin"] != "https://gov.chatgpt.com",
            "Account unavailable"
        );
        match a["structure"].as_str() {
            Some("personal") => Ok(self.user.clone()),
            Some("workspace") => self
                .workspace_user
                .clone()
                .context("Missing workspace membership"),
            _ => bail!("Unsupported account structure"),
        }
    }
}

pub async fn bounded(mut r: Response, max: usize) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    while let Some(chunk) = r
        .chunk()
        .await
        .map_err(|_| anyhow::anyhow!("Interrupted response"))?
    {
        ensure!(out.len() + chunk.len() <= max, "Response too large");
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

impl Client {
    pub fn new() -> Result<Self> {
        let mut builder = Http::builder()
            .user_agent(concat!("dot/", env!("CARGO_PKG_VERSION")))
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30));
        let (base, login) = if let Ok(port) = env::var("DOT_MOCK_PORT") {
            let port = port.parse::<u16>()?;
            builder = builder.no_proxy();
            (format!("http://127.0.0.1:{port}"), None)
        } else {
            (API.to_string(), Login::load()?)
        };
        let uploads = env::var_os("DOT_UPLOAD_DIR")
            .filter(|s| !s.is_empty())
            .map(std::fs::canonicalize)
            .transpose()?;
        if let Some(ref dir) = uploads {
            ensure!(
                dir.is_dir() && dir.parent().is_some(),
                "Choose a dedicated upload directory"
            );
        }
        Ok(Self {
            http: builder.build()?,
            base,
            login,
            viewer: OnceCell::new(),
            uploads,
        })
    }

    pub fn req(&self, method: Method, path: &str) -> RequestBuilder {
        self.http.request(method, format!("{}{path}", self.base))
    }
    pub fn segments(&self, method: Method, parts: &[&str]) -> Result<RequestBuilder> {
        Ok(self.http.request(method, endpoint(&self.base, parts)?))
    }
    pub fn logged_out(&self) -> bool {
        self.login.is_none() && self.base == API
    }
    pub fn authorize(&self, r: RequestBuilder) -> Result<RequestBuilder> {
        if let Some(auth) = &self.login {
            return Ok(r
                .bearer_auth(auth.current_token()?)
                .header("ChatGPT-Account-Id", &auth.account));
        }
        ensure!(
            !self.logged_out(),
            "未登录。请使用 Codex 文件登录或配置 DOT_ACCESS_TOKEN 后重启。"
        );
        Ok(r)
    }
    pub async fn json(&self, req: RequestBuilder) -> Result<V> {
        let r = self
            .authorize(req)?
            .send()
            .await
            .map_err(|_| anyhow::anyhow!("Dot request failed or timed out"))?;
        let status = r.status();
        if !status.is_success() {
            if status.as_u16() == 401 {
                bail!("Dot HTTP 401; renew your authorized login and restart");
            }
            if status.as_u16() == 503
                && let Ok(bytes) = bounded(r, 65536).await
                && let Ok(v) = serde_json::from_slice::<V>(&bytes)
                && v["detail"]["code"] == "aeon_reaction_delivery_unconfirmed"
            {
                bail!("Reaction stored, delivery unconfirmed");
            }
            bail!("Dot HTTP {}", status.as_u16());
        }
        let raw = bounded(r, LIMIT).await?;
        if raw.is_empty() {
            return Ok(json!({}));
        }
        serde_json::from_slice(&raw).context("Invalid Dot response")
    }
    pub async fn get(&self, path: &str) -> Result<V> {
        self.json(self.req(Method::GET, path)).await
    }
    async fn catalog(&self) -> Result<Vec<V>> {
        let mut cursor = None::<String>;
        let mut seen = HashSet::new();
        let mut ids = HashSet::new();
        let mut items = vec![];
        loop {
            let mut r = self
                .req(Method::GET, "/tbo")
                .query(&[("limit", "25"), ("include_room_preview", "false")]);
            if let Some(c) = cursor {
                r = r.query(&[("cursor", c)]);
            }
            let page = self.json(r).await?;
            for x in page["items"].as_array().context("Missing catalog")? {
                if x["status"] != "deleting" && ids.insert(field(x, "id")?.to_owned()) {
                    items.push(x.clone());
                }
            }
            let Some(c) = page["cursor"].as_str() else {
                break;
            };
            ensure!(
                seen.len() < 100 && seen.insert(c.to_owned()),
                "Repeated or excessive catalog cursor"
            );
            cursor = Some(c.to_owned());
        }
        Ok(items)
    }
    pub async fn list(&self) -> Result<V> {
        let mut entries = self.catalog().await.context("读取 Dot 目录")?;
        if entries.iter().all(|x| x["is_primary"].is_null())
            && let Ok(data) = self.get("/tbo/primary").await
            && let Some(dot) = data
                .get("profile")
                .filter(|d| d["status"] != "deleting" && d["id"].is_string())
        {
            entries.retain(|d| d["id"] != dot["id"]);
            let mut primary = dot.clone();
            primary["is_primary"] = json!(true);
            entries.insert(0, primary);
        }
        let items:Vec<_>=entries.iter().map(|x|json!({"id":x["id"],"display_name":x["display_name"],"is_primary":x["is_primary"],"scope":x["scope"],"status":x["status"],"is_paused":x["is_paused"]})).collect();
        Ok(json!({"items":items}))
    }

    async fn named(&self, name: &str) -> Result<V> {
        let req = self.segments(Method::GET, &["tbo", opaque(name, "dot_id")?])?;
        let entry = self.json(req).await.context("读取指定 Dot")?;
        ensure!(entry["id"] == name, "指定 Dot 的 ID 与返回结果不一致");
        Ok(entry)
    }

    async fn primary(&self) -> Result<V> {
        let mut entry = self.get("/tbo/primary").await.context("读取主 Dot")?["profile"].take();
        if entry.is_null() {
            let mut primary = self
                .catalog()
                .await
                .context("查找目录中的主 Dot")?
                .into_iter()
                .filter(|d| d["is_primary"] == true);
            entry = primary
                .next()
                .context("没有主 Dot。用 /dots 查看，再用 /use ID 选择")?;
            ensure!(
                primary.next().is_none(),
                "主 Dot 不唯一。用 /dots 查看，再用 /use ID 选择"
            );
        }
        if entry["messaging_room_id"].is_null()
            && entry["scope"] != "shared"
            && entry["status"] != "deleting"
        {
            return self
                .named(field(&entry, "id").context("主 Dot 缺少 profile.id")?)
                .await;
        }
        Ok(entry)
    }

    pub async fn room(&self, chosen: Option<&str>) -> Result<Room> {
        let viewer = self
            .viewer
            .get_or_try_init(|| async {
                if let Some(auth) = &self.login {
                    auth.viewer(&self.get("/wham/accounts/check").await?)
                } else {
                    Ok("viewer".into())
                }
            })
            .await
            .context("核对登录账号")?;
        let entry = match chosen {
            Some(name) => self.named(name).await?,
            None => self.primary().await?,
        };
        let dot = opaque(
            field(&entry, "id").context("Dot 缺少 profile.id")?,
            "profile.id",
        )?;
        ensure!(entry["status"] != "deleting", "Dot 正在删除");
        let room_id = if entry["scope"] == "shared" {
            ensure!(chosen.is_some(), "Choose a shared Dot explicitly");
            let dm = self
                .json(self.segments(Method::POST, &["messaging", "dots", dot, "dm"])?)
                .await?;
            field(&dm, "id")
                .context("共享 Dot 缺少私聊房间 ID")?
                .to_owned()
        } else {
            field(&entry, "messaging_room_id")?.to_owned()
        };
        self.verify_room(dot, &room_id, viewer, &entry).await
    }

    pub async fn recheck_room(&self, room: &Room) -> Result<Room> {
        let checked = self
            .verify_room(
                field(&room.info, "id")?,
                field(&room.info, "room_id")?,
                &room.viewer,
                &room.info,
            )
            .await?;
        ensure!(checked.bot == room.bot, "Dot 房间成员已改变，请重新连接");
        Ok(checked)
    }

    async fn verify_room(&self, dot: &str, room_id: &str, viewer: &str, entry: &V) -> Result<Room> {
        Uuid::parse_str(room_id).context("无效的房间 ID (messaging_room_id)，应为 UUID")?;
        let path = format!("/messaging/rooms/{room_id}");
        let r = self.get(&path).await.context("加载 Dot 房间")?;
        ensure!(
            r["id"] == room_id && r["aeon_id"] == dot && r["membership_status"] == "active",
            "Dot room changed or inactive"
        );
        let members = r["members"].as_array().context("Missing members")?;
        let mut human = members.iter().filter(|m| m["aeon_id"].is_null());
        ensure!(
            human
                .next()
                .is_some_and(|m| m["account_user_id"] == *viewer)
                && human.next().is_none(),
            "Room viewer mismatch"
        );
        let bot = field(
            members
                .iter()
                .find(|m| m["aeon_id"] == dot)
                .context("Missing Dot member")?,
            "account_user_id",
        )?
        .to_owned();
        ensure!(bot != viewer, "Invalid Dot member");
        let info = json!({"id":dot,"display_name":entry["display_name"],"room_id":room_id,"last_read_at":r["last_read_at"],"read_receipts":r["read_receipts"],"is_paused":entry["is_paused"]});
        Ok(Room {
            path,
            info,
            viewer: viewer.to_owned(),
            bot,
        })
    }
    pub async fn history(
        &self,
        room: &Room,
        before: Option<&str>,
        after: Option<&str>,
        root: Option<&str>,
    ) -> Result<V> {
        ensure!(
            before.is_none() || after.is_none(),
            "Choose before or after"
        );
        let mut r = self
            .req(Method::GET, &format!("{}/messages", room.path))
            .query(&[("limit", "20")]);
        for (key, val) in [
            ("before", before),
            ("after", after),
            ("reply_root_message_id", root),
        ] {
            if let Some(s) = val {
                ensure!(!s.is_empty() && s.len() <= 1024, "Invalid cursor");
                r = r.query(&[(key, s)]);
            }
        }
        let page = self.json(r).await?;
        let raw = page["items"].as_array().context("Missing messages")?;
        let mut prev = page["prev_cursor"].clone();
        if prev.is_null() && raw.len() == 20 {
            prev = raw[0]["id"].clone();
        }
        let items: Vec<_> = raw.iter().filter_map(|m| room.message(m)).collect();
        Ok(json!({"items":items,"prev_cursor":prev,"next_cursor":page["next_cursor"]}))
    }
    pub async fn send(
        &self,
        room: &Room,
        text: &str,
        ids: &[String],
        reply: Option<&str>,
        request: Uuid,
    ) -> Result<V> {
        let attachments: Vec<_> = ids
            .iter()
            .map(|x| json!({"type":"file","file_id":x}))
            .collect();
        let mut body = json!({"content":{"text":text,"attachments":attachments},"request_id":request,"idempotency_token":request});
        if let Some(parent) = reply {
            body["reply_to"] = json!({"message_id":opaque(parent,"reply_to")?});
        }
        let sent = self
            .json(
                self.req(Method::POST, &format!("{}/messages", room.path))
                    .json(&body),
            )
            .await;
        let matches = |m: &V| {
            m["request_id"] == request.to_string() && m["sender"] == "me" && m["id"].is_string()
        };
        if let Ok(ref msg) = sent
            && let Some(m) = room.message(msg)
            && matches(&m)
        {
            return Ok(m);
        }
        if let Ok(page) = self.history(room, None, None, None).await
            && let Some(m) = page["items"]
                .as_array()
                .and_then(|items| items.iter().find(|m| matches(m)))
        {
            return Ok(m.clone());
        }
        let reason = sent
            .err()
            .map(|e| e.to_string())
            .unwrap_or_else(|| "Mismatched acknowledgement".into());
        bail!(
            "{reason}. Send unconfirmed, check history before retrying. request_id={request} file_ids={ids:?}"
        )
    }
}
impl Room {
    fn message(&self, m: &V) -> Option<V> {
        if m["role"] != "user" || !m["deleted_at"].is_null() {
            return None;
        }
        let sender = if m["account_user_id"] == self.bot {
            "dot"
        } else if m["account_user_id"] == self.viewer {
            "me"
        } else {
            return None;
        };
        let files:Vec<_>=m["content"]["attachments"].as_array().into_iter().flatten().map(|a|
             json!({"type":a["type"],"file_id":a["file_id"],"name":a["file"]["name"],"mime_type":a["file"]["mime_type"],"thread_id":a["thread_id"]})).collect();
        Some(
            json!({"id":m["id"].as_str()?,"sender":sender,"content":{"text":m["content"]["text"],"attachments":files},
         "created_at":m["created_at"],"updated_at":m["updated_at"],"reply_to":m["reply_to"]["message_id"],
         "reply_root_message_id":m["reply_root_message_id"],"request_id":m["request_id"],"reactions":m["reactions"]}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn login() -> Login {
        Login {
            file: None,
            account: "selected".into(),
            user: "personal".into(),
            token: String::new(),
            workspace_user: Some("membership".into()),
        }
    }
    #[test]
    fn account_scope() {
        let a = login();
        let mut v = json!({"accounts":[{"id":"selected","structure":"personal"}]});
        assert_eq!(a.viewer(&v).unwrap(), "personal");
        v["accounts"][0]["structure"] = json!("workspace");
        assert_eq!(a.viewer(&v).unwrap(), "membership");
        v["accounts"][0]["can_access_with_session"] = json!(false);
        assert!(a.viewer(&v).is_err());
    }
    #[test]
    fn map_inventory_must_match() {
        let a = login();
        let mut v = json!({"accounts":{"selected":{"account":{"account_id":"selected","structure":"personal"}}},"account_ordering":["selected"]});
        assert_eq!(a.viewer(&v).unwrap(), "personal");
        v["account_ordering"] = json!(["another"]);
        assert!(a.viewer(&v).is_err());
    }
    #[test]
    fn filter_messages() {
        let room = Room {
            info: V::Null,
            bot: "dot".into(),
            viewer: "human".into(),
            path: String::new(),
        };
        let mut m = json!({"id":"m","role":"user","account_user_id":"other"});
        assert!(room.message(&m).is_none());
        m["account_user_id"] = json!("dot");
        assert_eq!(room.message(&m).unwrap()["sender"], "dot");
        m["deleted_at"] = json!("2026-12-30T01:02:03Z");
        assert!(room.message(&m).is_none());
    }
}
