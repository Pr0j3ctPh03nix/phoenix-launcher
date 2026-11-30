use anyhow::{bail, Context, Result};
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::downloader::{ChunkProgress, Downloader, Release};
use crate::manifest::Manifest;

use super::check::{resolve, Target};
use super::fs::{ensure_dir_writable, exe_path, sibling, swap};

pub struct Staged {
    exe: PathBuf,
    new: PathBuf,
}

pub fn fetch_verified(
    dl: &dyn Downloader,
    release: &Release,
    manifest: Option<&Manifest>,
    progress: ChunkProgress,
) -> Result<Staged> {
    fetch_verified_at(&exe_path()?, dl, release, manifest, progress)
}

pub fn swap_in(staged: &Staged) -> Result<PathBuf> {
    swap(&staged.exe, &staged.new)?;
    Ok(staged.exe.clone())
}

fn fetch_verified_at(
    exe: &Path,
    dl: &dyn Downloader,
    release: &Release,
    manifest: Option<&Manifest>,
    progress: ChunkProgress,
) -> Result<Staged> {
    let dir = exe.parent().context("the launcher executable has no parent directory")?;
    ensure_dir_writable(dir)?;

    let Target { asset, sha256: expected, size: expected_size } = resolve(dl, release, manifest)?;

    let new = sibling(exe, ".new.exe");
    let _ = std::fs::remove_file(&new);
    let result = if let Some(size) = expected_size {
        let mut capped = false;
        let mut guarded = |written: u64, total: Option<u64>| -> bool {
            if written > size {
                capped = true;
                return false;
            }
            progress(written, total)
        };
        let res = dl.download_to(&asset, &new, 0, &mut guarded);
        if res.is_err() && capped {
            let _ = std::fs::remove_file(&new);
            bail!(
                "{}: the source sent more than the signed {size} bytes — refusing (the host is \
                 misbehaving or hostile)",
                asset.name
            );
        }
        res
    } else {
        dl.download_to(&asset, &new, 0, progress)
    };
    if let Err(e) = result {
        let _ = std::fs::remove_file(&new);
        return Err(e).with_context(|| format!("downloading {}", asset.name));
    }
    if let Err(e) = verify(&new, &expected) {
        let _ = std::fs::remove_file(&new);
        return Err(e);
    }
    Ok(Staged { exe: exe.to_path_buf(), new })
}

fn verify(path: &Path, expected: &str) -> Result<()> {
    let size = std::fs::metadata(path)
        .with_context(|| format!("reading back {}", path.display()))?
        .len();
    if size == 0 {
        bail!("the downloaded launcher is empty");
    }
    let sha = crate::verify::sha256_file(path)
        .with_context(|| format!("hashing {}", path.display()))?;
    if !sha.eq_ignore_ascii_case(expected) {
        bail!("checksum mismatch: expected {expected}, got {sha}");
    }
    let mut magic = [0u8; 2];
    std::fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut magic))
        .with_context(|| format!("reading back {}", path.display()))?;
    if &magic != b"MZ" {
        bail!("the downloaded file is not a Windows executable");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::check::{available, signed_manifest, EXE_ASSET, SHA_ASSET};
    use super::*;
    use crate::config::Settings;
    use crate::downloader::Asset;
    use crate::engine;
    use crate::trust::Payload;

    fn stage(name: &str, body: &[u8], sha: Option<&str>) -> (PathBuf, crate::downloader::fake::Fake) {
        let (dir, fake) = stage_raw(name, body, sha);
        (dir, fake.no_manifest())
    }

    fn stage_raw(
        name: &str,
        body: &[u8],
        sha: Option<&str>,
    ) -> (PathBuf, crate::downloader::fake::Fake) {
        use sha2::Digest;
        let dir = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("phoenix-launcher.exe"), b"OLD LAUNCHER").unwrap();
        let digest = sha
            .map(str::to_string)
            .unwrap_or_else(|| hex::encode(sha2::Sha256::digest(body)));
        let sidecar = format!("{digest}  {EXE_ASSET}\n");
        let fake = crate::downloader::fake::Fake::new(
            "v999.0.0",
            "{}",
            vec![(EXE_ASSET, body), (SHA_ASSET, sidecar.as_bytes())],
        );
        (dir, fake)
    }

    fn stage_signed(
        name: &str,
        body: &[u8],
        manifest_sha: &str,
        payload: &str,
    ) -> (PathBuf, crate::downloader::fake::Fake) {
        let dir = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("phoenix-launcher.exe"), b"OLD LAUNCHER").unwrap();
        let sidecar = format!("{}  {EXE_ASSET}\n", "a".repeat(64));
        let manifest = serde_json::json!({
            "schema": 2,
            "payload_id": payload,
            "serial": 3,
            "version": "999.0.0",
            "files": [{
                "name": EXE_ASSET,
                "dest": "phoenix-launcher.exe",
                "sha256": manifest_sha,
                "size": body.len(),
            }]
        })
        .to_string();
        let fake = crate::downloader::fake::Fake::new(
            "v999.0.0",
            &manifest,
            vec![(EXE_ASSET, body), (SHA_ASSET, sidecar.as_bytes())],
        );
        (dir, fake)
    }

    fn settings() -> Settings {
        Settings::default()
    }

    fn apply_at(
        exe: &Path,
        settings: &Settings,
        dl: &dyn Downloader,
        release: &Release,
        progress: ChunkProgress,
    ) -> Result<PathBuf> {
        let manifest = signed_manifest(settings, dl, release)?;
        let staged = fetch_verified_at(exe, dl, release, manifest.as_ref(), progress)?;
        swap_in(&staged)
    }

    #[test]
    fn verify_rejects_bad_downloads() {
        use sha2::Digest;
        let digest = |b: &[u8]| hex::encode(sha2::Sha256::digest(b));
        let dir = std::env::temp_dir().join("phoenix-selfupdate-verify");
        let _ = std::fs::create_dir_all(&dir);

        let good = dir.join("good.exe");
        let payload: &[u8] = b"MZ\x90\x00payload";
        std::fs::write(&good, payload).unwrap();
        assert!(verify(&good, &"b".repeat(64)).is_err(), "checksum mismatch");
        assert!(verify(&good, &digest(payload)).is_ok());
        assert!(verify(&good, &digest(payload).to_uppercase()).is_ok());

        let empty = dir.join("empty.exe");
        std::fs::write(&empty, b"").unwrap();
        assert!(verify(&empty, &digest(b"")).is_err(), "empty download");

        let html = dir.join("portal.html.exe");
        let body: &[u8] = b"<!DOCTYPE html><html>nope";
        std::fs::write(&html, body).unwrap();
        assert!(verify(&html, &digest(body)).is_err(), "not a PE image");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn verify_hashes_the_file_not_the_stream() {
        use sha2::Digest;
        let dir = std::env::temp_dir().join("phoenix-selfupdate-ondisk");
        let _ = std::fs::create_dir_all(&dir);
        let p = dir.join("swapped.exe");
        let downloaded: &[u8] = b"MZ\x90\x00the bytes we fetched";
        let expected = hex::encode(sha2::Sha256::digest(downloaded));
        std::fs::write(&p, b"MZ\x90\x00tampered").unwrap();
        assert!(verify(&p, &expected).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_source_that_serves_a_bad_launcher_hash_fails_over() {
        use crate::config::Source;
        use std::sync::Arc;

        let good = b"MZ the launcher that was signed for";
        let sha = hex::encode(<sha2::Sha256 as sha2::Digest>::digest(good));
        let (dir, honest) = stage_signed("phoenix-selfupdate-failover", good, &sha, "launcher");
        let (_, liar) =
            stage_signed("phoenix-selfupdate-failover-liar", b"MZ not this", &sha, "launcher");
        let exe = dir.join("phoenix-launcher.exe");

        let peers: Vec<Arc<dyn Downloader>> = vec![Arc::new(liar), Arc::new(honest)];
        let sources = vec![Source::default(), Source::at("https://b.example")];
        let by_key: std::collections::HashMap<Option<String>, Arc<dyn Downloader>> =
            sources.iter().map(|s| s.url.clone()).zip(peers).collect();
        let dial: crate::source::Dial = Box::new(move |s: &Source| by_key[&s.url].clone());

        let staged = crate::source::walk(&dial, &sources, "r", None, |dl, release| {
            let manifest = signed_manifest(&settings(), dl, release)?;
            fetch_verified_at(&exe, dl, release, manifest.as_ref(), &mut |_, _| true)
        })
        .expect("the second source serves what the first promised");
        let out = swap_in(&staged).expect("and the swap runs once, outside the walk");

        assert_eq!(out, exe);
        assert_eq!(std::fs::read(&exe).unwrap(), good);
        assert!(!dir.join("phoenix-launcher.new.exe").exists());
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(std::env::temp_dir().join("phoenix-selfupdate-failover-liar"));
    }

    #[test]
    fn the_launcher_manifest_is_verified_once_per_update() {
        use std::sync::atomic::{AtomicU32, Ordering};
        struct Counting {
            inner: crate::downloader::fake::Fake,
            reads: AtomicU32,
        }
        impl Downloader for Counting {
            fn fetch_release(&self, r: &str, t: Option<&str>) -> Result<Release> {
                self.inner.fetch_release(r, t)
            }
            fn fetch_releases(&self, r: &str) -> Result<Vec<Release>> {
                self.inner.fetch_releases(r)
            }
            fn download(&self, a: &Asset) -> Result<Vec<u8>> {
                if a.name == engine::MANIFEST_ASSET {
                    self.reads.fetch_add(1, Ordering::SeqCst);
                }
                self.inner.download(a)
            }
            fn download_to(
                &self,
                a: &Asset,
                d: &Path,
                r: u64,
                p: ChunkProgress,
            ) -> Result<(u64, String)> {
                self.inner.download_to(a, d, r, p)
            }
        }

        let body: &[u8] = b"MZ\x90\x00ONE VERIFICATION";
        let sha = hex::encode(<sha2::Sha256 as sha2::Digest>::digest(body));
        let (dir, fake) = stage_signed("phoenix-selfupdate-once", body, &sha, "launcher");
        let dl = Counting { inner: fake, reads: AtomicU32::new(0) };
        let exe = dir.join("phoenix-launcher.exe");

        let release = dl.fetch_release("r", None).unwrap();
        let offer = available(&settings(), &dl, &release).unwrap().expect("999.0.0 is an upgrade");
        let staged =
            fetch_verified_at(&exe, &dl, &release, offer.manifest.as_ref(), &mut |_, _| true)
                .expect("the offer's own manifest is what resolves the exe");
        swap_in(&staged).unwrap();

        assert_eq!(std::fs::read(&exe).unwrap(), body);
        assert_eq!(
            dl.reads.load(Ordering::SeqCst),
            1,
            "the manifest crosses the wire once for the whole update"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn apply_downloads_verifies_and_swaps() {
        let (dir, fake) = stage("phoenix-selfupdate-apply", b"MZ\x90\x00NEW LAUNCHER", None);
        let exe = dir.join("phoenix-launcher.exe");
        let mut ticks = 0;
        let out = apply_at(
            &exe,
            &settings(),
            &fake,
            &fake.fetch_release("r", None).unwrap(),
            &mut |_, _| {
                ticks += 1;
                true
            },
        )
        .unwrap();

        assert_eq!(out, exe, "the returned path is the one to restart");
        assert_eq!(std::fs::read(&exe).unwrap(), b"MZ\x90\x00NEW LAUNCHER");
        assert_eq!(std::fs::read(sibling(&exe, ".old.exe")).unwrap(), b"OLD LAUNCHER");
        assert!(!sibling(&exe, ".new.exe").exists(), "staging is consumed");
        assert!(ticks > 0, "download progress reached the caller");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_corrupt_download_never_reaches_the_exe() {
        let (dir, fake) =
            stage("phoenix-selfupdate-corrupt", b"MZ\x90\x00NEW", Some(&"a".repeat(64)));
        let exe = dir.join("phoenix-launcher.exe");
        let err = apply_at(
            &exe,
            &settings(),
            &fake,
            &fake.fetch_release("r", None).unwrap(),
            &mut |_, _| true,
        )
        .unwrap_err();

        assert!(format!("{err:#}").contains("checksum mismatch"), "got: {err:#}");
        assert_eq!(std::fs::read(&exe).unwrap(), b"OLD LAUNCHER", "the working launcher is untouched");
        assert!(!sibling(&exe, ".new.exe").exists(), "the rejected binary is not left behind");
        assert!(!sibling(&exe, ".old.exe").exists(), "nothing was moved aside");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_release_without_a_checksum_is_refused() {
        let dir = std::env::temp_dir().join("phoenix-selfupdate-nosha");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("phoenix-launcher.exe");
        std::fs::write(&exe, b"OLD LAUNCHER").unwrap();
        let fake =
            crate::downloader::fake::Fake::new("v999.0.0", "{}", vec![(EXE_ASSET, b"MZ\x90\x00")])
                .no_manifest();

        let err = apply_at(
            &exe,
            &settings(),
            &fake,
            &fake.fetch_release("r", None).unwrap(),
            &mut |_, _| true,
        )
        .unwrap_err();
        assert!(format!("{err:#}").contains(SHA_ASSET), "got: {err:#}");
        assert_eq!(std::fs::read(&exe).unwrap(), b"OLD LAUNCHER");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_stale_partial_download_is_discarded_not_resumed() {
        let (dir, fake) = stage("phoenix-selfupdate-stale", b"MZ\x90\x00NEW LAUNCHER", None);
        let exe = dir.join("phoenix-launcher.exe");
        std::fs::write(sibling(&exe, ".new.exe"), b"JUNK FROM AN OLDER ATTEMPT").unwrap();

        apply_at(&exe, &settings(), &fake, &fake.fetch_release("r", None).unwrap(), &mut |_, _| true)
            .unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"MZ\x90\x00NEW LAUNCHER");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_signed_manifest_outranks_the_sha256_sidecar() {
        use sha2::Digest;
        let body: &[u8] = b"MZ\x90\x00NEW LAUNCHER";
        let (dir, fake) = stage_signed(
            "phoenix-selfupdate-signed",
            body,
            &hex::encode(sha2::Sha256::digest(body)),
            "launcher",
        );
        let exe = dir.join("phoenix-launcher.exe");
        apply_at(&exe, &settings(), &fake, &fake.fetch_release("r", None).unwrap(), &mut |_, _| true)
            .unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), body);

        let (dir2, fake) =
            stage_signed("phoenix-selfupdate-signed-bad", body, &"b".repeat(64), "launcher");
        let exe2 = dir2.join("phoenix-launcher.exe");
        let err = apply_at(
            &exe2,
            &settings(),
            &fake,
            &fake.fetch_release("r", None).unwrap(),
            &mut |_, _| true,
        )
        .unwrap_err();
        assert!(format!("{err:#}").contains("checksum mismatch"), "got: {err:#}");
        assert_eq!(std::fs::read(&exe2).unwrap(), b"OLD LAUNCHER");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&dir2);
    }

    #[test]
    fn a_manifest_without_a_signature_is_refused_rather_than_downgraded() {
        use sha2::Digest;
        let body: &[u8] = b"MZ\x90\x00NEW LAUNCHER";
        let (dir, fake) = stage_signed(
            "phoenix-selfupdate-stripped",
            body,
            &hex::encode(sha2::Sha256::digest(body)),
            "launcher",
        );
        let fake = fake.unsigned();
        let exe = dir.join("phoenix-launcher.exe");
        let err = apply_at(
            &exe,
            &settings(),
            &fake,
            &fake.fetch_release("r", None).unwrap(),
            &mut |_, _| true,
        )
        .unwrap_err();
        assert!(format!("{err:#}").contains("no signature"), "got: {err:#}");
        assert_eq!(std::fs::read(&exe).unwrap(), b"OLD LAUNCHER");
        assert!(!sibling(&exe, ".new.exe").exists(), "nothing was even downloaded");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_edited_signed_manifest_is_refused() {
        use sha2::Digest;
        let body: &[u8] = b"MZ\x90\x00NEW LAUNCHER";
        let (dir, mut fake) = stage_signed(
            "phoenix-selfupdate-edited",
            body,
            &hex::encode(sha2::Sha256::digest(body)),
            "launcher",
        );
        let doc = String::from_utf8(fake.assets["manifest.json"].clone()).unwrap();
        let edited = doc.replace(&hex::encode(sha2::Sha256::digest(body)), &"c".repeat(64));
        assert_ne!(edited, doc);
        fake.assets.insert("manifest.json".into(), edited.into_bytes());

        let exe = dir.join("phoenix-launcher.exe");
        let err = apply_at(
            &exe,
            &settings(),
            &fake,
            &fake.fetch_release("r", None).unwrap(),
            &mut |_, _| true,
        )
        .unwrap_err();
        assert!(format!("{err:#}").contains("does not match the file"), "got: {err:#}");
        assert_eq!(std::fs::read(&exe).unwrap(), b"OLD LAUNCHER");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_manifest_for_another_payload_is_refused() {
        use sha2::Digest;
        let body: &[u8] = b"MZ\x90\x00NEW LAUNCHER";
        let (dir, fake) = stage_signed(
            "phoenix-selfupdate-wrong-payload",
            body,
            &hex::encode(sha2::Sha256::digest(body)),
            "mod",
        );
        let exe = dir.join("phoenix-launcher.exe");
        let err = apply_at(
            &exe,
            &settings(),
            &fake,
            &fake.fetch_release("r", None).unwrap(),
            &mut |_, _| true,
        )
        .unwrap_err();
        assert!(format!("{err:#}").contains("\"launcher\" was asked for"), "got: {err:#}");
        assert_eq!(std::fs::read(&exe).unwrap(), b"OLD LAUNCHER");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_signed_manifest_that_does_not_name_the_exe_is_refused() {
        let body: &[u8] = b"MZ\x90\x00NEW LAUNCHER";
        let (dir, fake) = stage_signed("phoenix-selfupdate-unnamed", body, &"d".repeat(64), "launcher");
        let doc = String::from_utf8(fake.assets["manifest.json"].clone())
            .unwrap()
            .replace(EXE_ASSET, "something-else.exe");
        let fake = crate::downloader::fake::Fake::new("v999.0.0", &doc, vec![(EXE_ASSET, body)]);
        let exe = dir.join("phoenix-launcher.exe");
        let err = apply_at(
            &exe,
            &settings(),
            &fake,
            &fake.fetch_release("r", None).unwrap(),
            &mut |_, _| true,
        )
        .unwrap_err();
        assert!(format!("{err:#}").contains("no asset named something-else.exe"), "got: {err:#}");
        assert_eq!(std::fs::read(&exe).unwrap(), b"OLD LAUNCHER");
        assert!(!sibling(&exe, ".new.exe").exists(), "nothing was even downloaded");

        let doc = String::from_utf8(fake.assets["manifest.json"].clone())
            .unwrap()
            .replace("something-else.exe", "notes.txt");
        let fake = crate::downloader::fake::Fake::new("v999.0.0", &doc, vec![(EXE_ASSET, body)]);
        let err = apply_at(
            &exe,
            &settings(),
            &fake,
            &fake.fetch_release("r", None).unwrap(),
            &mut |_, _| true,
        )
        .unwrap_err();
        assert!(format!("{err:#}").contains("does not name a launcher"), "got: {err:#}");
        assert_eq!(std::fs::read(&exe).unwrap(), b"OLD LAUNCHER");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn launcher_mirror(body: &[u8]) -> (crate::test_http::TestServer, crate::mirror::Mirror, String) {
        use crate::test_http::{Canned, TestServer};
        use sha2::Digest;
        let hash = hex::encode(sha2::Sha256::digest(body));
        let manifest = serde_json::json!({
            "schema": 2,
            "payload_id": "launcher",
            "serial": 3,
            "version": "999.0.0",
            "files": [{
                "name": EXE_ASSET,
                "dest": "phoenix-launcher.exe",
                "sha256": hash,
                "size": body.len(),
            }]
        })
        .to_string()
        .into_bytes();
        let sig = crate::trust::testing::test_sig(&manifest).into_bytes();
        let blob_path: &'static str = Box::leak(format!("/launcher/blobs/{hash}").into_boxed_str());
        let blob = body.to_vec();
        let server = TestServer::start(move |_port| {
            let mut routes = std::collections::HashMap::new();
            routes.insert("/launcher/manifest.json", Canned::body(manifest));
            routes.insert("/launcher/manifest.json.minisig", Canned::body(sig));
            routes.insert(blob_path, Canned::body(blob));
            routes
        });
        let base = format!("http://127.0.0.1:{}", server.port);
        (server, crate::mirror::Mirror::new(&base, Payload::Launcher), hash)
    }

    #[test]
    fn the_launcher_exe_is_addressed_by_name_on_github_and_by_hash_on_a_mirror() {
        use sha2::Digest;
        let body: &[u8] = b"MZ\x90\x00A LAUNCHER, ADDRESSED TWO WAYS";
        let hash = hex::encode(sha2::Sha256::digest(body));

        let (dir, fake) = stage_signed("phoenix-selfupdate-shape-name", body, &hash, "launcher");
        assert!(!fake.content_addressed(), "the Fake stands in for GitHub: a release index");
        let release = fake.fetch_release("r", None).unwrap();
        let m = signed_manifest(&settings(), &fake, &release).unwrap();
        let t = resolve(&fake, &release, m.as_ref()).expect("resolves on a name-addressed source");
        assert_eq!(t.asset.name, EXE_ASSET, "GitHub serves the exe under the asset name");
        assert_eq!(t.sha256, hash);
        assert_eq!(t.size, Some(body.len() as u64), "the signed size caps the transfer");
        let _ = std::fs::remove_dir_all(&dir);

        let (server, mirror, hash2) = launcher_mirror(body);
        assert_eq!(hash2, hash);
        assert!(mirror.content_addressed());
        let release = mirror.fetch_release("ignored/repo", None).expect("the mirror's one release");
        assert!(release.asset(EXE_ASSET).is_none());
        let m = signed_manifest(&settings(), &mirror, &release).unwrap();
        let t =
            resolve(&mirror, &release, m.as_ref()).expect("resolves on a content-addressed source");
        assert_eq!(t.asset.name, hash, "a mirror serves the exe under its hash");
        assert_eq!(t.sha256, hash);
        assert_eq!(t.size, Some(body.len() as u64));
        assert_eq!(server.hits("/launcher/manifest.json"), 1);
        assert_eq!(server.hits("/launcher/manifest.json.minisig"), 1);
        assert_eq!(server.hits(&format!("/launcher/blobs/{hash}")), 0);
    }

    #[test]
    fn a_launcher_self_updates_from_a_mirror_by_hash() {
        let body: &[u8] = b"MZ\x90\x00A LAUNCHER BUILD SERVED BY A MIRROR";
        let (server, mirror, hash) = launcher_mirror(body);
        let dir = std::env::temp_dir().join("phoenix-selfupdate-from-mirror");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("phoenix-launcher.exe");
        std::fs::write(&exe, b"OLD LAUNCHER").unwrap();

        let release = mirror.fetch_release("ignored/repo", None).unwrap();
        assert!(
            available(&settings(), &mirror, &release).unwrap().is_some(),
            "the mirror's signed release is an upgrade"
        );
        let out = apply_at(&exe, &settings(), &mirror, &release, &mut |_, _| true).unwrap();
        assert_eq!(out, exe, "the returned path is the one to restart");
        assert_eq!(std::fs::read(&exe).unwrap(), body);
        assert_eq!(std::fs::read(sibling(&exe, ".old.exe")).unwrap(), b"OLD LAUNCHER");
        assert!(!sibling(&exe, ".new.exe").exists(), "staging is consumed");

        assert_eq!(server.hits(&format!("/launcher/blobs/{hash}")), 1, "fetched by hash, once");
        assert!(!server.saw_authorization(&format!("/launcher/blobs/{hash}")));
        assert_eq!(server.hits(&format!("/launcher/{EXE_ASSET}")), 0);
        assert_eq!(server.hits(&format!("/launcher/{SHA_ASSET}")), 0);
        assert_eq!(server.hits("/launcher/manifest.json"), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_release_that_predates_signing_still_installs_from_the_sidecar() {
        let (dir, fake) = stage("phoenix-selfupdate-legacy", b"MZ\x90\x00NEW LAUNCHER", None);
        assert!(fake.fetch_release("r", None).unwrap().asset("manifest.json").is_none());
        let exe = dir.join("phoenix-launcher.exe");
        apply_at(&exe, &settings(), &fake, &fake.fetch_release("r", None).unwrap(), &mut |_, _| true)
            .unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"MZ\x90\x00NEW LAUNCHER");
        let _ = std::fs::remove_dir_all(&dir);
    }

    struct OverflowingExe {
        inner: crate::downloader::fake::Fake,
        body: Vec<u8>,
        chunk: usize,
        calls: std::sync::atomic::AtomicU32,
        last_written: std::sync::atomic::AtomicU64,
    }

    impl crate::downloader::Downloader for OverflowingExe {
        fn fetch_release(&self, r: &str, t: Option<&str>) -> Result<Release> {
            self.inner.fetch_release(r, t)
        }
        fn fetch_releases(&self, r: &str) -> Result<Vec<Release>> {
            self.inner.fetch_releases(r)
        }
        fn download(&self, a: &Asset) -> Result<Vec<u8>> {
            self.inner.download(a)
        }
        fn download_to(
            &self,
            _asset: &Asset,
            dest: &Path,
            resume_from: u64,
            progress: ChunkProgress,
        ) -> Result<(u64, String)> {
            use sha2::Digest;
            use std::sync::atomic::Ordering;
            self.calls.fetch_add(1, Ordering::SeqCst);
            assert_eq!(resume_from, 0, "self-update never resumes");
            let mut file = std::fs::File::create(dest)?;
            let mut written = 0u64;
            for piece in self.body.chunks(self.chunk) {
                std::io::Write::write_all(&mut file, piece)?;
                written += piece.len() as u64;
                self.last_written.store(written, Ordering::SeqCst);
                if !progress(written, Some(self.body.len() as u64)) {
                    anyhow::bail!("download aborted");
                }
            }
            Ok((written, hex::encode(sha2::Sha256::digest(&self.body))))
        }
    }

    #[test]
    fn an_exe_stream_longer_than_its_signed_size_is_aborted_mid_transfer() {
        use sha2::Digest;
        use std::sync::atomic::Ordering;
        let declared: Vec<u8> = b"MZ\x90\x00HONEST LAUNCHER BUILD".to_vec();
        let hostile: Vec<u8> =
            declared.iter().copied().chain(std::iter::repeat(b'X').take(100_000)).collect();
        let (dir, fake) = stage_signed(
            "phoenix-selfupdate-exe-overcap",
            &declared,
            &hex::encode(sha2::Sha256::digest(&declared)),
            "launcher",
        );
        let dl = OverflowingExe {
            inner: fake,
            body: hostile,
            chunk: 16,
            calls: 0.into(),
            last_written: 0.into(),
        };
        let exe = dir.join("phoenix-launcher.exe");
        let release = dl.inner.fetch_release("r", None).unwrap();

        let err = apply_at(&exe, &settings(), &dl, &release, &mut |_, _| true).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("more than the signed"), "expected the size-cap refusal, got: {msg}");
        assert!(!msg.contains("aborted"), "must not read as an ordinary cancel: {msg}");
        assert_eq!(dl.calls.load(Ordering::SeqCst), 1, "no retry loop here to (mis)fire");
        assert_eq!(std::fs::read(&exe).unwrap(), b"OLD LAUNCHER", "the working launcher is untouched");
        assert!(!sibling(&exe, ".new.exe").exists(), "the oversized stream is not left behind");
        let last = dl.last_written.load(Ordering::SeqCst);
        assert!(
            (declared.len() as u64..declared.len() as u64 + dl.chunk as u64).contains(&last),
            "expected the abort within one chunk past the {}-byte signed size, got {last}",
            declared.len()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_exe_that_completes_exactly_at_the_signed_size_still_applies() {
        use sha2::Digest;
        let body: Vec<u8> = b"MZ\x90\x00A LAUNCHER BUILD OF A GIVEN LENGTH".to_vec();
        let (dir, fake) = stage_signed(
            "phoenix-selfupdate-exe-exact-cap",
            &body,
            &hex::encode(sha2::Sha256::digest(&body)),
            "launcher",
        );
        let dl = OverflowingExe {
            inner: fake,
            body: body.clone(),
            chunk: 7,
            calls: 0.into(),
            last_written: 0.into(),
        };
        let exe = dir.join("phoenix-launcher.exe");
        let release = dl.inner.fetch_release("r", None).unwrap();

        let out = apply_at(&exe, &settings(), &dl, &release, &mut |_, _| true).unwrap();
        assert_eq!(out, exe, "the returned path is the one to restart");
        assert_eq!(std::fs::read(&exe).unwrap(), body);
        assert!(!sibling(&exe, ".new.exe").exists(), "staging is consumed");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
