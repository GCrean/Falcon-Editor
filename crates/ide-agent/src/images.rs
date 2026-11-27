//! Fetching the pictures that generative UI refers to (`Image("https://...")`, or `data:` URIs).
use std::time::Duration;

use base64::Engine;

/// Pictures larger than this are refused.
pub const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageKind {
    Png,
    Jpeg,
    Gif,
    Webp,
    Bmp,
    Tiff,
    Svg,
}

#[derive(Clone, Debug)]
pub struct FetchedImage {
    pub bytes: Vec<u8>,
    pub kind: ImageKind,
}

/// The picture format of `bytes`, judged by its first bytes (the server's content type is not trusted).
pub fn sniff(bytes: &[u8]) -> Option<ImageKind> {
    let starts = |magic: &[u8]| bytes.starts_with(magic);
    if starts(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
        Some(ImageKind::Png)
    } else if starts(&[0xff, 0xd8, 0xff]) {
        Some(ImageKind::Jpeg)
    } else if starts(b"GIF87a") || starts(b"GIF89a") {
        Some(ImageKind::Gif)
    } else if bytes.len() > 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some(ImageKind::Webp)
    } else if starts(b"BM") && bytes.len() > 14 {
        Some(ImageKind::Bmp)
    } else if starts(&[b'I', b'I', 42, 0]) || starts(&[b'M', b'M', 0, 42]) {
        Some(ImageKind::Tiff)
    } else {
        let head = String::from_utf8_lossy(&bytes[..bytes.len().min(1024)]);
        let head = head.trim_start_matches('\u{feff}').trim_start().to_ascii_lowercase();
        (head.starts_with("<svg") || (head.starts_with("<?xml") && head.contains("<svg"))).then_some(ImageKind::Svg)
    }
}

/// Bytes of a `data:image/...;base64,...` URI.
pub fn decode_data_uri(src: &str) -> Result<Vec<u8>, String> {
    let rest = src.strip_prefix("data:").ok_or("not a data URI")?;
    let (meta, data) = rest.split_once(',').ok_or("malformed data URI")?;
    if meta.to_ascii_lowercase().contains(";base64") {
        base64::engine::general_purpose::STANDARD.decode(data.trim()).map_err(|e| format!("bad base64 data: {e}"))
    } else {
        // Percent-encoded text (typically an inline SVG).
        let raw = data.as_bytes();
        let mut out = Vec::with_capacity(raw.len());
        let mut i = 0;
        while i < raw.len() {
            if raw[i] == b'%' && i + 2 < raw.len() {
                if let (Some(hi), Some(lo)) = ((raw[i + 1] as char).to_digit(16), (raw[i + 2] as char).to_digit(16)) {
                    out.push((hi * 16 + lo) as u8);
                    i += 3;
                    continue;
                }
            }
            out.push(raw[i]);
            i += 1;
        }
        Ok(out)
    }
}

/// Download (or decode) the picture at `src`. Only `http`, `https` and `data:` sources are accepted,
/// the body is capped at [`MAX_IMAGE_BYTES`], and it must really be a picture.
pub async fn fetch_image(src: &str) -> Result<FetchedImage, String> {
    let src = src.trim();
    let bytes = if src.to_ascii_lowercase().starts_with("data:") {
        decode_data_uri(src)?
    } else if src.starts_with("http://") || src.starts_with("https://") {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(20))
            .user_agent(concat!("Falcon-Editor/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| e.to_string())?;
        let mut resp = client.get(src).send().await.map_err(|e| if e.is_timeout() { "timed out".to_string() } else { format!("could not download: {e}") })?;
        if !resp.status().is_success() {
            return Err(format!("the server answered HTTP {}", resp.status().as_u16()));
        }
        if resp.content_length().is_some_and(|n| n as usize > MAX_IMAGE_BYTES) {
            return Err("the picture is too large (over 8 MB)".into());
        }
        let mut body = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|e| format!("download failed: {e}"))? {
            body.extend_from_slice(&chunk);
            if body.len() > MAX_IMAGE_BYTES {
                return Err("the picture is too large (over 8 MB)".into());
            }
        }
        body
    } else {
        return Err("only http, https and data: pictures can be shown".into());
    };
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err("the picture is too large (over 8 MB)".into());
    }
    let kind = sniff(&bytes).ok_or("the address does not lead to a picture")?;
    Ok(FetchedImage { bytes, kind })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// A 1x1 PNG.
    const PNG: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0x0d, 0x49, 0x48, 0x44, 0x52, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0, 0x1f, 0x15, 0xc4, 0x89, 0, 0, 0, 0x0d,
        0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xff, 0xff, 0x3f, 0, 5, 0xfe, 0x02, 0xfe, 0xdc, 0xcc, 0x59, 0xe7, 0, 0, 0, 0, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];

    async fn serve_once(status: &'static str, body: Vec<u8>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/pic", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            let _ = sock.read(&mut buf).await;
            let head = format!("HTTP/1.1 {status}\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            let _ = sock.write_all(head.as_bytes()).await;
            let _ = sock.write_all(&body).await;
        });
        url
    }

    #[test]
    fn formats_are_recognised_by_content() {
        assert_eq!(sniff(PNG), Some(ImageKind::Png));
        assert_eq!(sniff(&[0xff, 0xd8, 0xff, 0xe0, 0]), Some(ImageKind::Jpeg));
        assert_eq!(sniff(b"GIF89a...."), Some(ImageKind::Gif));
        assert_eq!(sniff(b"RIFF\0\0\0\0WEBPVP8 "), Some(ImageKind::Webp));
        assert_eq!(sniff(b"  <svg xmlns=\"http://www.w3.org/2000/svg\"></svg>"), Some(ImageKind::Svg));
        assert_eq!(sniff(b"<?xml version=\"1.0\"?><svg></svg>"), Some(ImageKind::Svg));
        assert_eq!(sniff(b"<html><body>nope</body></html>"), None);
        assert_eq!(sniff(b""), None);
    }

    #[test]
    fn data_uris_decode() {
        use base64::Engine;
        let uri = format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(PNG));
        assert_eq!(decode_data_uri(&uri).unwrap(), PNG);
        assert_eq!(decode_data_uri("data:image/svg+xml,%3Csvg%3E%3C/svg%3E").unwrap(), b"<svg></svg>");
        assert!(decode_data_uri("data:image/png;base64,!!!").is_err());
        assert!(decode_data_uri("http://x").is_err());
    }

    #[tokio::test]
    async fn downloads_a_picture_and_rejects_everything_else() {
        let url = serve_once("200 OK", PNG.to_vec()).await;
        let img = fetch_image(&url).await.unwrap();
        assert_eq!((img.kind, img.bytes.len()), (ImageKind::Png, PNG.len()));

        let url = serve_once("200 OK", b"<html>not a picture</html>".to_vec()).await;
        assert!(fetch_image(&url).await.unwrap_err().contains("picture"));

        let url = serve_once("404 Not Found", Vec::new()).await;
        assert!(fetch_image(&url).await.unwrap_err().contains("404"));

        assert!(fetch_image("file:///etc/passwd").await.is_err());
        assert!(fetch_image("ftp://example.com/a.png").await.is_err());
    }

    #[tokio::test]
    async fn oversized_pictures_are_refused() {
        let url = serve_once("200 OK", vec![0u8; MAX_IMAGE_BYTES + 10]).await;
        assert!(fetch_image(&url).await.unwrap_err().contains("too large"));
    }
}
