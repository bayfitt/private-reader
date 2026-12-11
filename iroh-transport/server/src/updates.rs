use crate::rendezvous::Allowlist;
use anyhow::{ensure, Context, Result};
use iroh::endpoint::{Connection, RecvStream, SendStream};
use iroh::protocol::{AcceptError, ProtocolHandler};
use iroh::EndpointId;
use reader_shared::updates::{Release, Reply, Request, MAX_FRAME};
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::io::SeekFrom;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio::sync::Semaphore;
use tokio::time::{sleep, timeout};

const CHUNK: usize = 32 * 1024;
const BYTES_PER_SECOND: u64 = 625_000;
const OFFER: Duration = Duration::from_secs(30);
const RECONNECT: Duration = Duration::from_secs(15);
const WAITING_IDLE: Duration = Duration::from_secs(120);
const IO_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_WAITING: usize = 256;

#[derive(Debug)]
pub struct Updates {
    release: Release,
    apk: PathBuf,
    approval: Option<Allowlist>,
    queue: Mutex<Queue>,
    connections: Semaphore,
}

impl Updates {
    pub fn load(directory: &Path, approval: Option<Allowlist>) -> Result<Option<Self>> {
        let manifest = match std::fs::read(directory.join("release.json")) {
            Ok(data) => data,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error).context("read release manifest"),
        };
        ensure!(manifest.len() <= MAX_FRAME, "release manifest too large");
        let release: Release = serde_json::from_slice(&manifest)?;
        ensure!(release.valid(), "invalid release manifest");
        let apk = directory.join("reader.apk");
        let mut archive = std::fs::File::open(&apk)?;
        let metadata = archive.metadata()?;
        ensure!(
            metadata.is_file() && metadata.len() == release.size,
            "APK size differs"
        );
        let mut digest = Sha256::new();
        std::io::copy(&mut archive, &mut digest)?;
        ensure!(
            format!("{:x}", digest.finalize()) == release.sha256,
            "APK digest differs"
        );
        Ok(Some(Self {
            release,
            apk,
            approval,
            queue: Mutex::default(),
            connections: Semaphore::new(48),
        }))
    }

    fn matches(&self, version: u32, sha256: &str) -> bool {
        !self.release.paused
            && version == self.release.version_code
            && sha256 == self.release.sha256
    }

    async fn serve(
        &self,
        connection: &Connection,
        mut send: SendStream,
        mut recv: RecvStream,
    ) -> Result<()> {
        let frame = timeout(IO_TIMEOUT, recv.read_to_end(MAX_FRAME)).await??;
        let key = connection.remote_id();
        let request: Request = postcard::from_bytes(&frame)?;
        let reply = match request {
            Request::Check => Reply::Release(self.release.clone()),
            Request::Join { version, sha256 } if self.matches(version, &sha256) => self
                .queue
                .lock()
                .expect("update queue poisoned")
                .join(key, Instant::now()),
            Request::Fetch {
                version,
                sha256,
                offset,
            } if self.matches(version, &sha256) && offset < self.release.size => {
                if self
                    .queue
                    .lock()
                    .expect("update queue poisoned")
                    .begin(key, Instant::now())
                {
                    let mut transfer = Transfer {
                        queue: &self.queue,
                        key,
                        finished: false,
                    };
                    let result = self.stream(&mut send, offset).await;
                    transfer.finished = result.is_ok();
                    return result;
                }
                Reply::Rejected
            }
            _ => Reply::Unavailable,
        };
        header(&mut send, &reply).await?;
        send.finish()?;
        Ok(())
    }

    async fn stream(&self, send: &mut SendStream, offset: u64) -> Result<()> {
        let mut file = tokio::fs::File::open(&self.apk).await?;
        file.seek(SeekFrom::Start(offset)).await?;
        let mut remaining = self.release.size - offset;
        header(send, &Reply::Stream(remaining)).await?;
        let mut buffer = vec![0; CHUNK];
        while remaining > 0 {
            let length = remaining.min(CHUNK as u64) as usize;
            timeout(IO_TIMEOUT, file.read_exact(&mut buffer[..length])).await??;
            sleep(Duration::from_nanos(
                length as u64 * 1_000_000_000 / BYTES_PER_SECOND,
            ))
            .await;
            timeout(IO_TIMEOUT, send.write_all(&buffer[..length])).await??;
            remaining -= length as u64;
        }
        send.finish()?;
        ensure!(
            timeout(IO_TIMEOUT, send.stopped()).await??.is_none(),
            "update receiver stopped"
        );
        Ok(())
    }
}

async fn header(send: &mut SendStream, reply: &Reply) -> Result<()> {
    let frame = postcard::to_allocvec(reply)?;
    timeout(IO_TIMEOUT, async {
        send.write_all(&(frame.len() as u32).to_be_bytes()).await?;
        send.write_all(&frame).await
    })
    .await??;
    Ok(())
}

impl ProtocolHandler for Updates {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        let Ok(_slot) = self.connections.try_acquire() else {
            connection.close(2u32.into(), b"busy");
            return Ok(());
        };
        if self.approval.as_ref().is_some_and(|list| {
            !list
                .read()
                .is_ok_and(|allowed| allowed.contains_key(&connection.remote_id()))
        }) {
            connection.close(1u32.into(), b"approval required");
            return Ok(());
        }
        while let Ok(Ok((send, recv))) =
            timeout(Duration::from_secs(90), connection.accept_bi()).await
        {
            let _ = self.serve(&connection, send, recv).await;
        }
        connection.close(0u32.into(), b"update session ended");
        Ok(())
    }
}

#[derive(Debug, Default)]
struct Queue {
    waiting: VecDeque<(EndpointId, Instant)>,
    active: Option<Slot>,
}

#[derive(Debug)]
struct Slot {
    key: EndpointId,
    expires: Instant,
    streaming: bool,
}

impl Queue {
    fn advance(&mut self, now: Instant) {
        self.waiting.retain(|(_, expires)| *expires > now);
        if self
            .active
            .as_ref()
            .is_some_and(|slot| !slot.streaming && slot.expires <= now)
        {
            self.active = None;
        }
        if self.active.is_none() {
            if let Some((key, _)) = self.waiting.pop_front() {
                self.active = Some(Slot {
                    key,
                    expires: now + OFFER,
                    streaming: false,
                });
            }
        }
    }

    fn join(&mut self, key: EndpointId, now: Instant) -> Reply {
        self.advance(now);
        if self.active.as_ref().is_some_and(|slot| slot.key == key) {
            return Reply::Ready;
        }
        if let Some((position, (_, expiry))) = self
            .waiting
            .iter_mut()
            .enumerate()
            .find(|(_, entry)| entry.0 == key)
        {
            *expiry = now + WAITING_IDLE;
            return Reply::Waiting(position as u16 + 1);
        }
        if self.waiting.len() >= MAX_WAITING {
            return Reply::Rejected;
        }
        self.waiting.push_back((key, now + WAITING_IDLE));
        self.advance(now);
        if self.active.as_ref().is_some_and(|slot| slot.key == key) {
            Reply::Ready
        } else {
            Reply::Waiting(self.waiting.len() as u16)
        }
    }

    fn begin(&mut self, key: EndpointId, now: Instant) -> bool {
        self.advance(now);
        if let Some(slot) = self
            .active
            .as_mut()
            .filter(|slot| slot.key == key && !slot.streaming)
        {
            slot.streaming = true;
            return true;
        }
        false
    }

    fn end(&mut self, key: EndpointId, now: Instant, finished: bool) {
        if let Some(slot) = self.active.as_mut().filter(|slot| slot.key == key) {
            if finished {
                self.active = None;
            } else {
                slot.streaming = false;
                slot.expires = now + RECONNECT;
            }
        }
        self.advance(now);
    }
}

struct Transfer<'a> {
    queue: &'a Mutex<Queue>,
    key: EndpointId,
    finished: bool,
}

impl Drop for Transfer<'_> {
    fn drop(&mut self) {
        if let Ok(mut queue) = self.queue.lock() {
            queue.end(self.key, Instant::now(), self.finished);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::SecretKey;

    #[test]
    fn grants_one_fifo_slot_and_reserves_brief_reconnect() {
        let [a, b, c] = std::array::from_fn(|_| SecretKey::generate().public());
        let now = Instant::now();
        let mut queue = Queue::default();
        assert!(matches!(queue.join(a, now), Reply::Ready));
        assert!(matches!(queue.join(b, now), Reply::Waiting(1)));
        assert!(matches!(queue.join(c, now), Reply::Waiting(2)));
        assert!(matches!(queue.join(b, now), Reply::Waiting(1)));
        assert!(queue.begin(a, now));
        assert!(!queue.begin(b, now));
        queue.end(a, now, false);
        assert!(queue.begin(a, now + Duration::from_secs(1)));
        queue.end(a, now, true);
        assert!(!queue.begin(c, now));
        assert!(queue.begin(b, now));
        queue.end(b, now, false);
        assert!(queue.begin(c, now + RECONNECT));
    }
}
