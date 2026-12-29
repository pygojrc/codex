//! Read Codex's file-backed ChatGPT login. Codex exclusively owns refresh and writes.
use super::Login;
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::{
    env,
    ffi::OsString,
    fs::OpenOptions,
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
struct Cache {
    auth_mode: Option<String>,
    tokens: Option<Tokens>,
}

#[derive(Deserialize)]
struct Tokens {
    access_token: String,
    account_id: Option<String>,
}

fn auth_path(codex: Option<OsString>, home: Option<OsString>) -> Option<PathBuf> {
    codex
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            home.filter(|s| !s.is_empty())
                .map(|v| PathBuf::from(v).join(".codex"))
        })
        .map(|dir| dir.join("auth.json"))
}

impl Login {
    pub(super) fn load() -> Result<Option<Self>> {
        let override_token = env::var_os("DOT_ACCESS_TOKEN")
            .map(|s| {
                s.into_string()
                    .map_err(|_| anyhow::anyhow!("Invalid DOT_ACCESS_TOKEN"))
            })
            .transpose()?;
        let path = auth_path(env::var_os("CODEX_HOME"), env::var_os("HOME"));
        Self::select(override_token.as_deref(), path.as_deref())
    }

    fn select(value: Option<&str>, path: Option<&Path>) -> Result<Option<Self>> {
        if let Some(token) = value.map(str::trim).filter(|s| !s.is_empty()) {
            return Self::parse(token.to_owned())
                .map(Some)
                .map_err(|_| anyhow::anyhow!("Invalid DOT_ACCESS_TOKEN override"));
        }
        match path {
            Some(p) => Self::read(p),
            None => Ok(None),
        }
    }

    fn read(path: &Path) -> Result<Option<Self>> {
        let mut opts = OpenOptions::new();
        opts.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let file = match opts.open(path) {
            Ok(f) => f,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e).context("Cannot open Codex auth.json"),
        };
        const MAX: u64 = 1024 * 1024;
        let meta = file.metadata()?;
        ensure!(
            meta.is_file() && meta.len() <= MAX,
            "Expected a regular Codex auth.json up to 1 MiB"
        );
        let mut reader = std::io::BufReader::new(file.take(MAX + 1));
        let cache: Cache = serde_json::from_reader(&mut reader)
            .map_err(|_| anyhow::anyhow!("Invalid Codex auth.json"))?;
        if !matches!(
            cache.auth_mode.as_deref(),
            None | Some("chatgpt" | "chatgptAuthTokens")
        ) {
            return Ok(None);
        }
        let Some(tokens) = cache.tokens else {
            return Ok(None);
        };
        let mut login = Self::parse(tokens.access_token)
            .map_err(|_| anyhow::anyhow!("Invalid ChatGPT login in auth.json"))?;
        ensure!(
            tokens
                .account_id
                .as_ref()
                .is_none_or(|a| a == &login.account),
            "Codex account mismatch"
        );
        login.file = Some(path.to_owned());
        Ok(Some(login))
    }

    pub(super) fn current_token(&self) -> Result<String> {
        let Some(path) = &self.file else {
            return Ok(self.token.clone());
        };
        let next = Self::read(path)?.context("Codex signed out. Sign in and restart Dot.")?;
        ensure!(
            self.account == next.account
                && self.user == next.user
                && self.workspace_user == next.workspace_user,
            "Codex identity changed. Restart Dot to switch accounts."
        );
        Ok(next.token)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use serde_json::json;
    use std::fs;
    struct Dir(PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn temp() -> Dir {
        let p = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&p).unwrap();
        Dir(p)
    }
    fn synthetic(user: &str, rev: u8) -> String {
        let data = json!({"https://api.openai.com/auth":{"chatgpt_account_id":"a","chatgpt_user_id":user},"revision":rev});
        format!("fixture.{}.test", URL_SAFE_NO_PAD.encode(data.to_string()))
    }
    fn save(p: &Path, user: &str, rev: u8) {
        fs::write(p,json!({"auth_mode":"chatgpt","tokens":{"account_id":"a","access_token":synthetic(user,rev)}}).to_string()).unwrap();
    }
    #[test]
    fn path_order() {
        assert_eq!(
            auth_path(None, Some("/home/test".into())).unwrap(),
            PathBuf::from("/home/test/.codex/auth.json")
        );
        assert_eq!(
            auth_path(Some("/other".into()), Some("/home/test".into())).unwrap(),
            PathBuf::from("/other/auth.json")
        );
        assert_eq!(auth_path(None, None), None);
    }
    #[test]
    fn override_skips_file_and_invalid_override_stops() {
        let d = temp();
        let p = d.0.join("auth.json");
        fs::write(&p, "invalid").unwrap();
        assert!(
            Login::select(Some(&synthetic("test", 1)), Some(&p))
                .unwrap()
                .unwrap()
                .file
                .is_none()
        );
        save(&p, "test", 2);
        assert!(Login::select(Some("bad"), Some(&p)).is_err());
        assert!(
            Login::select(Some("  "), Some(&p))
                .unwrap()
                .unwrap()
                .file
                .is_some()
        );
    }
    #[test]
    fn rotation_logout_and_switch() {
        let d = temp();
        let p = d.0.join("auth.json");
        assert!(Login::read(&p).unwrap().is_none());
        save(&p, "test", 1);
        let login = Login::read(&p).unwrap().unwrap();
        save(&p, "test", 2);
        assert!(login.current_token().unwrap() == synthetic("test", 2));
        save(&p, "other", 3);
        assert!(login.current_token().is_err());
        fs::remove_file(&p).unwrap();
        assert!(login.current_token().is_err());
    }
    #[test]
    fn reject_malformed_or_non_chatgpt() {
        let d = temp();
        let p = d.0.join("auth.json");
        fs::write(&p, r#"{"auth_mode":"apikey","OPENAI_API_KEY":"test"}"#).unwrap();
        assert!(Login::read(&p).unwrap().is_none());
        fs::write(&p, r#"{"tokens":{"access_token":"private-fixture"}}"#).unwrap();
        let err = Login::read(&p).err().unwrap();
        assert!(!format!("{err:#}").contains("private-fixture"));
        fs::write(
            &p,
            json!({"tokens":{"access_token":synthetic("test",1),"account_id":"b"}}).to_string(),
        )
        .unwrap();
        assert!(Login::read(&p).is_err());
    }
}
