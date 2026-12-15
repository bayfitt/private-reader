//! The Android package is shared. A private invite is tried in the inactive
//! profile, never over the working reader. A durable selector changes only
//! after registration and an authenticated WireGuard handshake.
use super::*;
use crate::bootstrap::key;
use std::os::unix::fs::MetadataExt;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Profile {
    Legacy,
    First,
    Second,
}

impl Profile {
    fn read(base: &Path) -> Result<Self> {
        let selector = base.join("selected");
        if !selector.try_exists()? {
            return Ok(Self::Legacy);
        }
        let md = fs::symlink_metadata(&selector)?;
        ensure!(
            md.is_file() && md.len() == 1 && md.mode() & 0o077 == 0,
            "invalid selector"
        );
        match fs::read(selector)?.as_slice() {
            b"1" => Ok(Self::First),
            b"2" => Ok(Self::Second),
            _ => bail!("invalid selector"),
        }
    }
    fn next(self) -> Self {
        if self == Self::First {
            Self::Second
        } else {
            Self::First
        }
    }
    fn path(self, base: &Path) -> PathBuf {
        match self {
            Self::Legacy => base.to_owned(),
            Self::First => base.join("profile-1"),
            Self::Second => base.join("profile-2"),
        }
    }
    fn select(self, base: &Path) -> Result<()> {
        let marker = match self {
            Self::First => b"1",
            Self::Second => b"2",
            Self::Legacy => bail!("cannot overwrite legacy profile"),
        };
        let tmp = base.join("selected.pending");
        if tmp.try_exists()? {
            fs::remove_file(&tmp)?;
        }
        let mut file = OpenOptions::new()
            .create_new(true)
            .mode(0o600)
            .write(true)
            .open(&tmp)?;
        file.write_all(marker)?;
        file.sync_all()?;
        fs::rename(tmp, base.join("selected"))?;
        File::open(base)?.sync_all()?;
        Ok(())
    }
}

fn require_private(path: &Path) -> Result<()> {
    let md = fs::symlink_metadata(path)?;
    ensure!(
        md.is_dir() && md.mode() & 0o077 == 0,
        "private directory required"
    );
    Ok(())
}

/// Only public trust anchors may be supplied by the release packager.
fn pins(pair: &Pairing) -> Result<()> {
    if let Some(pin) = option_env!("READER_AUTHORITY_PIN") {
        ensure!(key(pin)? == pair.root, "unrecognized invite signer");
    }
    if let Some(pin) = option_env!("READER_HUB_PIN") {
        ensure!(key(pin)? == pair.profile.hub, "unrecognized hub");
    }
    Ok(())
}

pub(crate) fn serial(slot: Option<&Transport>) -> &str {
    slot.filter(|t| t.pair.token.is_none())
        .map_or("", |t| t.pair.serial())
}

pub(crate) fn open(slot: &mut Option<Transport>, base: &Path, bundled: &str) -> Result<String> {
    ensure!(base.is_absolute(), "invalid app path");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(base)?;
    require_private(base)?;
    let profile = Profile::read(base)?;
    let dir = profile.path(base);
    if profile != Profile::Legacy {
        require_private(&dir)?;
        ensure!(
            load(&dir)?.is_some_and(|p| p.token.is_none()),
            "incomplete selected profile"
        );
    }
    if !bundled.is_empty() {
        pins(&Pairing::parse(bundled)?)?;
    }
    Transport::configure(slot, &dir, bundled, false)
}

fn prepare(
    base: &Path,
    current: Option<&Transport>,
    next: Profile,
    fresh: &Pairing,
    input: &str,
) -> Result<Transport> {
    let dir = next.path(base);
    ensure!(
        next != Profile::Legacy && current.is_none_or(|t| t.dir != dir),
        "active slot"
    );
    if dir.try_exists()? {
        require_private(&dir)?;
        // Reuse the exact device keys when the broker spent the token just
        // before a disconnect. Never reuse a lease under a different code.
        if !load(&dir)?.is_some_and(|old| {
            old.root == fresh.root
                && old.signed == fresh.signed
                && old.serial() == fresh.serial()
                && old.discovery == fresh.discovery
        }) {
            fs::remove_dir_all(&dir)?;
        }
    }
    if !dir.try_exists()? {
        fs::DirBuilder::new().mode(0o700).create(&dir)?;
        if let Some(active) = current {
            let device = active.dir.join("device.bin");
            let md = fs::symlink_metadata(&device)?;
            ensure!(
                md.is_file() && md.len() <= 1024 && md.mode() & 0o077 == 0,
                "invalid device"
            );
            let data = Zeroizing::new(fs::read(device)?);
            let mut f = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(dir.join("device.bin"))?;
            f.write_all(&data)?;
            f.sync_all()?;
        }
        File::open(base)?.sync_all()?;
    }
    let mut candidate = None;
    Transport::configure(&mut candidate, &dir, input, false)?;
    candidate.context("unconfigured invitation")
}

pub(crate) async fn enroll(
    slot: &mut Option<Transport>,
    base: &Path,
    input: &str,
) -> Result<String> {
    let fresh = Pairing::parse(input)?;
    pins(&fresh)?;
    if slot.is_none() {
        open(slot, base, "")?;
    }
    let active = Profile::read(base)?;
    ensure!(
        slot.as_ref().is_none_or(|t| t.dir == active.path(base)),
        "profile changed"
    );
    let now = now()?;
    ensure!(fresh.profile.expires > now, "expired invitation");
    if let Some(t) = slot.as_mut() {
        // A previously minted APK may have stopped mid-registration.
        if t.pair.root == fresh.root
            && t.pair.signed == fresh.signed
            && t.pair.serial() == fresh.serial()
            && t.pair.discovery == fresh.discovery
        {
            if t.pair.token.is_some() {
                t.connect(false).await.context("connection unavailable")?;
            }
            return Ok(t.id());
        }
    }
    fresh.validate_new(slot.as_ref().map(|t| &t.pair), now)?;
    let next = active.next();
    let prior = LOG.lock().unwrap_or_else(|e| e.into_inner()).enrollment;
    let result = async {
        let mut candidate = prepare(base, slot.as_ref(), next, &fresh, input)?;
        candidate
            .connect(false)
            .await
            .context("connection unavailable")?;
        ensure!(
            candidate.pair.token.is_none() && candidate.session.is_some(),
            "incomplete enrollment"
        );
        next.select(base)?;
        let hub = candidate.id();
        *slot = Some(candidate);
        Ok(hub)
    }
    .await;
    if result.is_err() {
        set_enrollment(prior);
        if slot.is_some() {
            note("Invitation not activated · previous profile retained", true);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use control_proto::{Bootstrap, Site, public};

    fn pair(epoch: u64, token: u8) -> Result<Pairing> {
        Pairing::issue(
            &[3; 32],
            Bootstrap {
                epoch,
                expires: now()? + 3600,
                hub: [6; 32],
                primary: Site {
                    onion_id: public(&[5; 32]),
                    lease_key: public(&[11; 32]),
                },
                standby: None,
            },
            [13; 32],
            [token; 32],
            vec!["192.0.2.1:51820".parse()?],
        )
    }

    #[tokio::test]
    async fn interrupted_enrollment_retries_same_identity_and_preserves_previous_device()
    -> Result<()> {
        let base = std::env::temp_dir().join(format!(
            "reader-slots-{}",
            hex::encode(getrandom::u64().unwrap().to_le_bytes())
        ));
        fs::DirBuilder::new().mode(0o700).create(&base)?;
        let mut slot = None;
        assert!(open(&mut slot, &base, "")?.is_empty());
        assert!(serial(slot.as_ref()).is_empty());
        let fresh = pair(5, 17)?;
        let uri = fresh.uri()?;
        let staged = prepare(&base, None, Profile::First, &fresh, &uri)?;
        let node = staged.reader.node_public();
        drop(staged);
        assert!(open(&mut slot, &base, "")?.is_empty());
        let mut staged = prepare(&base, None, Profile::First, &fresh, &uri)?;
        assert_eq!(node, staged.reader.node_public());
        staged.pair.clear_token();
        save(&staged.dir, &staged.pair)?;
        drop(staged);
        assert!(open(&mut slot, &base, "")?.is_empty());
        Profile::First.select(&base)?;
        assert_eq!(open(&mut slot, &base, "")?, hex::encode([6; 32]));
        assert_eq!(serial(slot.as_ref()), fresh.serial());
        let old = fs::read(base.join("profile-1/active.json"))?;
        assert!(!std::str::from_utf8(&old)?.contains(&hex::encode([17; 32])));
        let newer = pair(6, 19)?;
        let trial = prepare(&base, slot.as_ref(), Profile::Second, &newer, &newer.uri()?)?;
        assert_eq!(trial.reader.node_public(), node);
        drop(trial);
        assert!(enroll(&mut slot, &base, "malformed").await.is_err());
        assert!(enroll(&mut slot, &base, &pair(3, 9)?.uri()?).await.is_err());
        assert_eq!(serial(slot.as_ref()), fresh.serial());
        assert_eq!(fs::read(base.join("profile-1/active.json"))?, old);
        assert!(Profile::read(&base)? == Profile::First);
        drop(slot);
        fs::write(base.join("selected"), "../")?;
        assert!(open(&mut None, &base, "").is_err());
        fs::remove_dir_all(base)?;
        Ok(())
    }
}
