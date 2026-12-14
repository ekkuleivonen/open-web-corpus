use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::sync::Weak;

use anyhow::{Result, ensure};
use owc_control::{ControlError, ErrorCode, Visit};

use super::{
    Key, Limits, Pointer, Replication, Servers, Statements, disk, index, merge, routes::Hit,
};

const UNAVAILABLE: &str = "visit unavailable: incomplete archive lookup or no verified response";
const PENDING: &str = "publication pending: this visit is still in an open archive";
const MISSING: &str = "no such capture in this computer’s sealed archives";

impl Replication {
    fn fits(&self, pointer: Pointer) -> bool {
        pointer.end().is_ok()
            && Limits::read(&self.dir)
                .is_ok_and(|limits| limits.fits_in_memory(pointer.length + 2048))
    }

    pub(super) async fn local_bytes<T: Send + 'static>(
        &self,
        pointer: Pointer,
        read: impl FnOnce(Vec<u8>) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        ensure!(self.fits(pointer));
        let dir = self.dir.clone();
        tokio::task::spawn_blocking(move || {
            let path = pointer.segment.path(&dir, "archive");
            let path = if path.try_exists()? {
                path
            } else {
                pointer.segment.path(&dir, "replicas")
            };
            ensure!(pointer.end()? <= disk::Stamp::read(&path)?.size());
            let mut file = File::open(path)?;
            file.seek(SeekFrom::Start(pointer.start))?;
            let mut warc = vec![0; pointer.length as usize];
            file.read_exact(&mut warc)?;
            read(warc)
        })
        .await?
    }

    async fn read_local(&self, id: [u8; 32], pointer: Pointer) -> Result<Visit> {
        self.local_bytes(pointer, move |warc| {
            owc_store::verify_visit(&warc, id)?;
            Ok(Visit {
                warc,
                chunk_bytes: 0,
                proof_bytes: 0,
            })
        })
        .await
    }

    async fn read_remote(&self, id: [u8; 32], pointer: Pointer, days: Servers) -> Option<Visit> {
        if !self.fits(pointer) {
            return None;
        }
        let segment = pointer.segment;
        let mut holders = self.index(segment, Statements::new()).unwrap_or_default();
        for hit in self.search(Key::HoldersV1(segment), days).await {
            if let Hit::Holders(statements) = hit
                && self.verify(segment, &statements).is_ok()
            {
                merge(&mut holders, statements);
            }
        }
        holders.remove(&self.endpoint.id());
        let mut holders: Vec<_> = holders.into_values().filter(|s| s.stored).collect();
        let offers = self.neighbours.lock().unwrap().offers();
        holders.sort_by_key(|s| {
            (
                !offers.contains_key(&s.addr.id),
                std::cmp::Reverse(s.issued),
            )
        });
        for statement in holders.into_iter().take(super::routes::CONTACTS) {
            if let Ok(visit) = self.range(statement.addr, pointer).await
                && let Ok(Some(verified)) = tokio::task::spawn_blocking(move || {
                    owc_store::verify_visit(&visit.warc, id).ok().map(|_| visit)
                })
                .await
            {
                return Some(verified);
            }
        }
        None
    }

    pub(crate) async fn visit(&self, id: [u8; 32], local: bool) -> Result<Visit, ControlError> {
        let generation = self.generation.load(super::Ordering::Relaxed);
        let covered = self.progress.lock().unwrap().covered == Some(generation);
        let pointer = self.lookup(id).await;
        if let Ok(Some((pointer, _))) = &pointer
            && let Ok(visit) = self.read_local(id, *pointer).await
        {
            return Ok(visit);
        }
        let pending = self
            .writer
            .get()
            .and_then(Weak::upgrade)
            .and_then(|writer| writer.with_store(|s| s.pending(id)));
        if pending == Some(true) {
            return Err(ControlError::new(ErrorCode::VisitPending, PENDING));
        }
        if local {
            let progress = self.progress.lock().unwrap();
            if pending == Some(false)
                && matches!(pointer, Ok(None))
                && covered
                && progress.covered == Some(generation)
                && self.generation.load(super::Ordering::Relaxed) == generation
                && (progress.count == Some(0) || self.dir.join(index::DATABASE).is_file())
            {
                return Err(ControlError::new(ErrorCode::VisitMissing, MISSING));
            }
            return Err(ControlError::new(ErrorCode::VisitUnavailable, UNAVAILABLE));
        }
        let mut pointers = Vec::new();
        if let Ok(Some(pointer)) = pointer {
            pointers.push(pointer);
        }
        for hit in self.search(Key::CaptureV1(id), Servers::new()).await {
            if let Hit::Visit(found, days) = hit {
                if let Some((_, known)) = pointers.iter_mut().find(|(p, _)| *p == found) {
                    known.extend(days);
                    continue;
                }
                if let Ok(visit) = self.read_local(id, found).await {
                    return Ok(visit);
                }
                pointers.push((found, days));
            }
        }
        for (pointer, days) in pointers {
            if let Some(visit) = self.read_remote(id, pointer, days).await {
                return Ok(visit);
            }
        }
        Err(ControlError::new(ErrorCode::VisitUnavailable, UNAVAILABLE))
    }
}
