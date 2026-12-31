//! Reuse unchanged OCI layers and large resources from local `.actr` packages
//! when updating a Service from a delta-capable artifact endpoint.

use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::Duration,
};

use actr_pack::oci::delta::{Index, MAX_INDEX_BYTES, Segment, layers, valid_digest};
use anyhow::{Context, Result, ensure};
use reqwest::{Client, StatusCode, Url};
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;
use tokio::io::AsyncWriteExt;

const INDEX_TIMEOUT: Duration = Duration::from_secs(30);

/// Try to assemble `expected_sha256` into a private temporary file in
/// `destination.parent()` by reusing verified segments from existing local
/// `.actr` packages and downloading only missing segments.
///
/// Returns `Ok(None)` when the endpoint is not a delta artifact URL, no local
/// `.actr` package shares any segment, or the server does not expose `/index`.
pub(crate) async fn try_download(
    client: &Client,
    url: &Url,
    destination: &Path,
    limit: u64,
    timeout: Duration,
    expected_sha256: &str,
) -> Result<Option<NamedTempFile>> {
    if !url.path().ends_with("/actr/packages/artifact")
        || !valid_digest(expected_sha256)
        || !url
            .query_pairs()
            .any(|(name, value)| name == "sha256" && value == expected_sha256)
    {
        return Ok(None);
    }
    let Some(search_dir) = destination.parent() else {
        return Ok(None);
    };
    let dir = search_dir.to_path_buf();
    let skip = destination.to_path_buf();
    let reusable = tokio::task::spawn_blocking(move || reusable_segments(&dir, &skip)).await?;
    if reusable.is_empty() {
        return Ok(None);
    }

    let index_response = client
        .get(endpoint(url, "index"))
        .timeout(INDEX_TIMEOUT)
        .send()
        .await?;
    if index_response.status() != StatusCode::OK {
        return Ok(None);
    }
    let index_bytes = read_bounded(index_response, MAX_INDEX_BYTES as usize).await?;
    let index = Index::parse(&index_bytes, expected_sha256)?;
    ensure!(
        index.archive_size <= limit,
        "delta archive exceeds download limit"
    );

    let has_overlap = index.segments.iter().any(|segment| {
        reusable
            .get(&segment.sha256)
            .is_some_and(|(_, _, len)| *len == segment.length)
    });
    if !has_overlap {
        return Ok(None);
    }

    let mut staged = NamedTempFile::new_in(search_dir)?;
    let mut whole_hash = Sha256::new();
    let mut written = 0u64;
    let mut reused_bytes = 0u64;
    let mut transferred_bytes = 0u64;

    for segment in &index.segments {
        if let Some((source_path, offset, len)) = reusable.get(&segment.sha256)
            && *len == segment.length
        {
            let source_path = source_path.clone();
            let offset = *offset;
            let expected_seg = segment.clone();
            let dest_file = staged.as_file().try_clone()?;
            let saved_hash = whole_hash.clone();
            let copied = tokio::task::spawn_blocking(move || {
                copy_local_segment(
                    &source_path,
                    offset,
                    &expected_seg,
                    dest_file,
                    written,
                    saved_hash,
                )
            })
            .await??;
            if let Some(next_hash) = copied {
                whole_hash = next_hash;
                written += segment.length;
                reused_bytes += segment.length;
                continue;
            }
        }

        download_segment(
            client,
            segment_url(url, segment),
            segment,
            staged.as_file_mut(),
            written,
            &mut whole_hash,
            timeout,
        )
        .await?;
        written += segment.length;
        transferred_bytes += segment.length;
    }

    ensure!(
        written == index.archive_size,
        "delta archive size does not match index"
    );
    ensure!(
        hex::encode(whole_hash.finalize()) == expected_sha256,
        "delta archive SHA-256 mismatch"
    );
    staged.as_file().sync_all()?;
    tracing::info!(
        sha256 = %expected_sha256,
        reused_bytes,
        transferred_bytes,
        "assembled service package using local delta reuse"
    );
    Ok(Some(staged))
}

fn reusable_segments(directory: &Path, skip: &Path) -> BTreeMap<String, (PathBuf, u64, u64)> {
    let mut found = BTreeMap::new();
    let Ok(entries) = fs::read_dir(directory) else {
        return found;
    };
    for entry in entries.flatten().take(128) {
        if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        let path = entry.path();
        if path == skip || path.extension().and_then(|ext| ext.to_str()) != Some("actr") {
            continue;
        }
        let Ok(mut file) = File::open(&path) else {
            continue;
        };
        if let Ok(segments) = layers(&mut file) {
            for segment in segments {
                found
                    .entry(segment.sha256)
                    .or_insert_with(|| (path.clone(), segment.offset, segment.length));
            }
        }
    }
    found
}

fn copy_local_segment(
    source_path: &Path,
    offset: u64,
    segment: &Segment,
    mut dest: File,
    pos: u64,
    mut whole_hash: Sha256,
) -> Result<Option<Sha256>> {
    dest.seek(SeekFrom::Start(pos))?;
    let outcome = (|| -> Result<bool> {
        let mut source = File::open(source_path)?;
        if !source.metadata()?.is_file() {
            return Ok(false);
        }
        source.seek(SeekFrom::Start(offset))?;
        let mut seg_hash = Sha256::new();
        let mut remaining = segment.length;
        let mut buf = vec![0u8; 256 * 1024];
        while remaining > 0 {
            let want = remaining.min(buf.len() as u64) as usize;
            let n = source.read(&mut buf[..want])?;
            if n == 0 {
                return Ok(false);
            }
            dest.write_all(&buf[..n])?;
            seg_hash.update(&buf[..n]);
            whole_hash.update(&buf[..n]);
            remaining -= n as u64;
        }
        Ok(hex::encode(seg_hash.finalize()) == segment.sha256)
    })();
    match outcome {
        Ok(true) => Ok(Some(whole_hash)),
        Ok(false) | Err(_) => {
            dest.set_len(pos)?;
            dest.seek(SeekFrom::Start(pos))?;
            Ok(None)
        }
    }
}

async fn download_segment(
    client: &Client,
    url: Url,
    segment: &Segment,
    dest: &mut File,
    pos: u64,
    whole_hash: &mut Sha256,
    timeout: Duration,
) -> Result<()> {
    let mut response = client.get(url).timeout(timeout).send().await?;
    ensure!(
        response.status() == StatusCode::OK,
        "delta segment request rejected with {}",
        response.status()
    );
    ensure!(
        response
            .content_length()
            .is_none_or(|len| len == segment.length),
        "delta segment Content-Length mismatch"
    );
    dest.seek(SeekFrom::Start(pos))?;
    let mut writer = tokio::io::BufWriter::with_capacity(
        256 * 1024,
        tokio::fs::File::from_std(dest.try_clone()?),
    );
    let mut seg_hash = Sha256::new();
    let mut remaining = segment.length;
    while let Some(chunk) = response.chunk().await? {
        remaining = remaining
            .checked_sub(chunk.len() as u64)
            .context("delta segment exceeds declared length")?;
        writer.write_all(&chunk).await?;
        seg_hash.update(&chunk);
        whole_hash.update(&chunk);
    }
    writer.flush().await?;
    drop(writer);
    ensure!(remaining == 0, "delta segment truncated");
    ensure!(
        hex::encode(seg_hash.finalize()) == segment.sha256,
        "delta segment SHA-256 mismatch"
    );
    Ok(())
}

async fn read_bounded(mut response: reqwest::Response, limit: usize) -> Result<Vec<u8>> {
    ensure!(
        response
            .content_length()
            .is_none_or(|len| len <= limit as u64),
        "delta index exceeds size limit"
    );
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            chunk.len() <= limit.saturating_sub(bytes.len()),
            "delta index exceeds size limit"
        );
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn endpoint(url: &Url, suffix: &str) -> Url {
    let mut target = url.clone();
    target.set_path(&format!("{}/{suffix}", url.path()));
    target
}

fn segment_url(url: &Url, segment: &Segment) -> Url {
    let mut target = endpoint(url, "segment");
    target
        .query_pairs_mut()
        .clear()
        .extend_pairs(url.query_pairs().filter(|(name, _)| name != "segment"))
        .append_pair("segment", &segment.sha256);
    target
}

#[cfg(test)]
mod tests {
    use super::*;
    use actr_pack::oci::{CONTAINER_PROFILE, OciLimits, pack_oci_package};
    use ed25519_dalek::SigningKey;
    use serde_json::{Value, json};
    use std::{
        io::Cursor,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };
    use tokio::io::AsyncReadExt;

    fn oci_package(version: &str, weights: &[u8], runtime: &[u8]) -> Vec<u8> {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("bin")).unwrap();
        let mut tar =
            tar::Builder::new(File::create(dir.path().join("bin/service.oci.tar")).unwrap());
        let mut append = |name: &str, bytes: &[u8]| {
            let mut h = tar::Header::new_ustar();
            h.set_size(bytes.len() as u64);
            h.set_mode(0o644);
            tar.append_data(&mut h, name, bytes).unwrap();
        };
        let layer_bytes = vec![7u8; 64 * 1024];
        let layer_sha = hex::encode(Sha256::digest(&layer_bytes));
        append(&format!("blobs/sha256/{layer_sha}"), &layer_bytes);
        let layer = json!({
            "digest": format!("sha256:{layer_sha}"),
            "size": layer_bytes.len(),
            "mediaType": "application/vnd.oci.image.layer.v1.tar"
        });
        let config_bytes = serde_json::to_vec(&json!({
            "os": "linux",
            "architecture": "amd64",
            "rootfs": {"type": "layers", "diff_ids": [layer["digest"]]}
        }))
        .unwrap();
        let config_sha = hex::encode(Sha256::digest(&config_bytes));
        append(&format!("blobs/sha256/{config_sha}"), &config_bytes);
        let config = json!({
            "digest": format!("sha256:{config_sha}"),
            "size": config_bytes.len(),
            "mediaType": "application/vnd.oci.image.config.v1+json"
        });
        let manifest_bytes = serde_json::to_vec(&json!({
            "schemaVersion": 2,
            "config": config,
            "layers": [layer]
        }))
        .unwrap();
        let manifest_sha = hex::encode(Sha256::digest(&manifest_bytes));
        append(&format!("blobs/sha256/{manifest_sha}"), &manifest_bytes);
        let descriptor = json!({
            "digest": format!("sha256:{manifest_sha}"),
            "size": manifest_bytes.len(),
            "mediaType": "application/vnd.oci.image.manifest.v1+json"
        });
        append(
            "index.json",
            &serde_json::to_vec(&json!({"schemaVersion": 2, "manifests": [descriptor]})).unwrap(),
        );
        append("oci-layout", br#"{"imageLayoutVersion":"1.0.0"}"#);
        tar.finish().unwrap();

        fs::create_dir(dir.path().join("resources")).unwrap();
        fs::write(dir.path().join("resources/runtime.squashfs"), runtime).unwrap();
        fs::write(dir.path().join("resources/weights.bin"), weights).unwrap();
        let key = SigningKey::from_bytes(&[19; 32]);
        let manifest: Value = json!({
            "format": "actr-package/2",
            "actr": {"publisher": "example.org", "name": "llm", "version": version},
            "workload": {
                "profile": CONTAINER_PROFILE,
                "entry": "bin/service.oci.tar",
                "oci": {
                    "digest": descriptor["digest"],
                    "platform": "linux/amd64",
                    "ipc": "actr.oci-ipc/1",
                    "args": ["/app/service"]
                }
            },
            "host": {"profile": "actr.oci-host/1", "api": "1.0.0"},
            "signature": {"algorithm": "ed25519", "key-id": "placeholder"},
            "files": [
                {"path": "bin/service.oci.tar", "role": "workload", "media-type": "application/x-tar", "size": 0, "sha256": "0".repeat(64)},
                {"path": "resources/runtime.squashfs", "role": "resource", "media-type": "application/octet-stream", "size": 0, "sha256": "0".repeat(64)},
                {"path": "resources/weights.bin", "role": "resource", "media-type": "application/octet-stream", "size": 0, "sha256": "0".repeat(64)}
            ]
        });
        pack_oci_package(
            serde_json::from_value(manifest).unwrap(),
            dir.path(),
            &key,
            Cursor::new(Vec::new()),
            OciLimits::default(),
        )
        .unwrap()
        .into_inner()
    }

    async fn delta_http_server(
        archive: Vec<u8>,
        index: Index,
    ) -> (Url, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let bytes_sent = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&bytes_sent);
        let index_json = serde_json::to_vec(&index).unwrap();
        let sha = index.archive_sha256.clone();
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let mut req = [0u8; 4096];
                let Ok(n) = stream.read(&mut req).await else {
                    break;
                };
                if n == 0 {
                    continue;
                }
                let head = String::from_utf8_lossy(&req[..n]);
                let target = head
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("");
                let (status, body): (&str, Vec<u8>) = if target
                    .starts_with("/actr/packages/artifact/index?")
                {
                    ("200 OK", index_json.clone())
                } else if let Some(query) = target.strip_prefix("/actr/packages/artifact/segment?")
                {
                    let seg = query
                        .split('&')
                        .find_map(|pair| pair.strip_prefix("segment="))
                        .unwrap_or("");
                    if let Some(part) = index.segments.iter().find(|s| s.sha256 == seg) {
                        let start = part.offset as usize;
                        let end = start + part.length as usize;
                        counter.fetch_add(part.length as usize, Ordering::SeqCst);
                        ("200 OK", archive[start..end].to_vec())
                    } else {
                        ("404 Not Found", Vec::new())
                    }
                } else {
                    ("404 Not Found", Vec::new())
                };
                let header = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(header.as_bytes()).await;
                let _ = stream.write_all(&body).await;
                let _ = stream.shutdown().await;
            }
        });
        let url = Url::parse(&format!(
            "http://{addr}/actr/packages/artifact?sha256={sha}"
        ))
        .unwrap();
        (url, bytes_sent, handle)
    }

    #[tokio::test]
    async fn reuses_local_weights_and_oci_layer_across_service_updates() {
        let weights = vec![55u8; 2 << 20];
        let v1 = oci_package("1.0.0", &weights, &vec![1u8; (1 << 20) + 11]);
        let v2 = oci_package("1.0.1", &weights, &vec![2u8; (1 << 20) + 97]);
        let v1_sha = hex::encode(Sha256::digest(&v1));
        let v2_sha = hex::encode(Sha256::digest(&v2));

        let dir = tempfile::tempdir().unwrap();
        let v1_path = dir.path().join(format!("{v1_sha}.actr"));
        fs::write(&v1_path, &v1).unwrap();

        let mut v2_file = tempfile::tempfile().unwrap();
        v2_file.write_all(&v2).unwrap();
        let index = Index::from_package(&mut v2_file).unwrap();

        let (url, sent, server) = delta_http_server(v2.clone(), index).await;
        let client = Client::builder().no_proxy().build().unwrap();
        let dest = dir.path().join(format!("{v2_sha}.actr"));
        let staged = try_download(
            &client,
            &url,
            &dest,
            16 << 20,
            Duration::from_secs(30),
            &v2_sha,
        )
        .await
        .unwrap()
        .expect("delta download should succeed using local v1 package");
        staged.persist(&dest).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), v2);
        // Unchanged 2 MiB weights + 64 KiB OCI layer were reused from local v1.
        assert!(sent.load(Ordering::SeqCst) < v2.len() - weights.len());

        // Corrupt the local v1 weights in place and ensure delta falls back to
        // downloading the damaged segment cleanly without corrupting output.
        let weights_sha = hex::encode(Sha256::digest(&weights));
        let mut v1_file = File::open(&v1_path).unwrap();
        let weights_offset = layers(&mut v1_file)
            .unwrap()
            .into_iter()
            .find(|s| s.sha256 == weights_sha)
            .unwrap()
            .offset as usize;
        let mut corrupt_v1 = v1.clone();
        corrupt_v1[weights_offset + 1024] ^= 0xff;
        fs::write(&v1_path, &corrupt_v1).unwrap();
        fs::remove_file(&dest).unwrap();
        sent.store(0, Ordering::SeqCst);

        let staged = try_download(
            &client,
            &url,
            &dest,
            16 << 20,
            Duration::from_secs(30),
            &v2_sha,
        )
        .await
        .unwrap()
        .expect("delta download should recover by downloading corrupt segment");
        staged.persist(&dest).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), v2);
        assert!(sent.load(Ordering::SeqCst) >= weights.len());

        // Empty directory skips delta entirely with zero HTTP requests.
        let empty = tempfile::tempdir().unwrap();
        let empty_dest = empty.path().join(format!("{v2_sha}.actr"));
        sent.store(0, Ordering::SeqCst);
        assert!(
            try_download(
                &client,
                &url,
                &empty_dest,
                16 << 20,
                Duration::from_secs(30),
                &v2_sha,
            )
            .await
            .unwrap()
            .is_none()
        );
        assert_eq!(sent.load(Ordering::SeqCst), 0);

        server.abort();
    }
}
