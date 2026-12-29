//! Derived from Codex tui/src/dot/upload.rs. Never send login headers to storage.
use crate::client::{Client, Room, bounded, field, file_id};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::{
    Method, Url,
    multipart::{Form, Part},
};
use serde::Deserialize;
use serde_json::{Value as V, json};
use std::{io::Read, time::Duration};

pub const MAX: usize = 20 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub name: String,
    pub base64: Option<String>,
}

fn mime(name: &str, b: &[u8]) -> Result<&'static str> {
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    let image = if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if b.starts_with(&[255, 216, 255]) {
        "image/jpeg"
    } else if b.starts_with(b"GIF89a") || b.starts_with(b"GIF87a") {
        "image/gif"
    } else if b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WEBP") {
        "image/webp"
    } else if b.get(4..8) == Some(b"ftyp") {
        match b.get(8..12) {
            Some(b"heic" | b"heix" | b"hevc" | b"hevx") => "image/heic",
            Some(b"mif1" | b"msf1") => "image/heif",
            _ => "",
        }
    } else {
        ""
    };
    if !image.is_empty() {
        return Ok(image);
    }
    Ok(match ext.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "heif" | "heic" => {
            bail!("Invalid image signature")
        }
        "txt" => "text/plain",
        "md" => "text/markdown",
        "csv" => "text/csv",
        "json" => "application/json",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    })
}
impl Input {
    pub fn load(self, client: &Client) -> Result<(Part, usize)> {
        let n = self.name;
        ensure!(
            !n.is_empty()
                && n.chars().count() <= 128
                && !n.starts_with('.')
                && !n.contains(['/', '\\', ':', '"'])
                && !n.chars().any(char::is_control),
            "Use a single visible filename"
        );
        let bytes = if let Some(data) = self.base64 {
            ensure!(data.len() <= MAX.div_ceil(3) * 4, "Attachment too large");
            STANDARD.decode(data).context("Invalid Base64")?
        } else {
            let dir = client
                .uploads
                .as_ref()
                .context("Set DOT_UPLOAD_DIR or supply base64")?;
            ensure!(
                !n.eq_ignore_ascii_case("auth.json"),
                "Refusing to upload a login file"
            );
            let path = dir.join(&n);
            let mut opts = std::fs::OpenOptions::new();
            opts.read(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
            }
            ensure!(path.symlink_metadata()?.is_file(), "Expected regular file");
            let f = opts.open(path)?;
            ensure!(f.metadata()?.is_file(), "Expected regular file");
            let mut b = vec![];
            f.take(MAX as u64 + 1).read_to_end(&mut b)?;
            b
        };
        let len = bytes.len();
        ensure!(len > 0 && len <= MAX, "Expected 1 byte to 20 MiB");
        let m = mime(&n, &bytes)?;
        Ok((Part::bytes(bytes).file_name(n).mime_str(m)?, len))
    }
}

fn location(base: &str, link: &str) -> Result<(Url, bool)> {
    ensure!(
        !link.starts_with("//") && !link.contains('\\'),
        "Invalid download URL"
    );
    let root = Url::parse(&format!("{base}/"))?;
    let mut url = root.join(link)?;
    ensure!(
        url.username().is_empty() && url.password().is_none(),
        "Invalid download URL"
    );
    if url.origin() == root.origin() {
        let path = url
            .path()
            .strip_prefix("/backend-api/")
            .map(|p| format!("/{p}"))
            .unwrap_or_else(|| url.path().to_owned());
        ensure!(
            matches!(
                path.as_str(),
                "/estuary/content" | "/estuary/content/" | "/estuary/decryption_proxy"
            ) || path
                .strip_prefix("/estuary/public_content/enc/")
                .is_some_and(|p| file_id(p).is_ok()),
            "Refused content path"
        );
        url.set_path(&format!("{}{path}", root.path().trim_end_matches('/')));
        return Ok((url, true));
    }
    ensure!(
        root.scheme() == "https"
            && url.scheme() == "https"
            && url.port().is_none()
            && url.host_str().is_some_and(
                |h| h.ends_with(".oaiusercontent.com") || h.ends_with(".blob.core.windows.net")
            ),
        "Refused storage origin"
    );
    Ok((url, false))
}
impl Client {
    pub async fn upload(&self, room: &Room, part: Part) -> Result<String> {
        let r = self
            .req(Method::POST, &format!("{}/files", room.path))
            .multipart(Form::new().part("file", part))
            .timeout(Duration::from_secs(180));
        let v = self.json(r).await?;
        Ok(file_id(field(&v, "id")?)?.to_owned())
    }
    pub async fn download(&self, room: &Room, file: &str) -> Result<V> {
        let v = self
            .get(&format!("{}/files/{}", room.path, file_id(file)?))
            .await?;
        ensure!(v["id"] == file, "File mismatch");
        let (url, first) = location(&self.base, field(&v, "download_url")?)?;
        let request = if first {
            let path = url
                .as_str()
                .strip_prefix(&self.base)
                .context("Invalid file URL")?;
            self.authorize(self.req(Method::GET, path))?
        } else {
            self.http.get(url)
        };
        let r = request
            .send()
            .await
            .map_err(|_| anyhow::anyhow!("Download failed"))?;
        ensure!(
            r.status().is_success(),
            "Download HTTP {}",
            r.status().as_u16()
        );
        let data = bounded(r, MAX).await?;
        Ok(
            json!({"file_id":file,"name":v["name"],"mime_type":v["mime_type"],"base64":STANDARD.encode(data)}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn download_origins() {
        let b = "https://chatgpt.com/backend-api";
        assert!(location(b, "/estuary/content?x=1").unwrap().1);
        assert!(!location(b, "https://a.oaiusercontent.com/f").unwrap().1);
        for bad in [
            "//a.oaiusercontent.com",
            "/auth",
            "https://other.example/file",
            "http://bad.oaiusercontent.com/x",
        ] {
            assert!(location(b, bad).is_err());
        }
    }
    #[test]
    fn content_types() {
        assert_eq!(mime("foo.bin", b"GIF89a").unwrap(), "image/gif");
        assert_eq!(mime("readme.md", b"text").unwrap(), "text/markdown");
        assert!(mime("foo.png", b"text").is_err());
    }
}
