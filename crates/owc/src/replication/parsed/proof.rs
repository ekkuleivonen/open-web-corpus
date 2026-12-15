use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use iroh::Signature;
use iroh_blobs::{Hash, format::collection::Collection};
use owc_store::sealed::{self, Entry};
use serde::{Deserialize, Serialize};

use super::{Page, Replication, Root, Tree, tree};

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::replication) struct PartKey {
    pub(super) source: Hash,
    pub(super) id: Hash,
    pub(super) generation: u64,
    pub hash: Hash,
}

impl PartKey {
    pub(in crate::replication) fn new(source: Hash, entry: &Entry) -> Result<Self> {
        Ok(Self {
            source,
            id: Hash::from_bytes(entry.view.range.id),
            generation: entry.generation,
            hash: Hash::new(minicbor::to_vec(entry)?),
        })
    }

    pub(super) fn receipts(self, folder: &Path) -> PathBuf {
        folder.join(format!("holders-{}", self.hash.to_hex()))
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Certificate {
    pub generation: u64,
    signature: Signature,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Proof {
    pub root: Root,
    pub seal: Certificate,
    position: usize,
    branch: Vec<Page>,
    signature: Signature,
}

#[derive(Clone, Serialize, Deserialize)]
pub(in crate::replication) struct Head {
    pub(super) root: Root,
    pub(super) seal: Certificate,
}

impl Head {
    pub(super) fn of(entry: &Entry) -> Result<Self> {
        let proof: Proof = serde_json::from_slice(&entry.proof)?;
        Ok(Self {
            root: proof.root,
            seal: proof.seal,
        })
    }
}

fn collection(view: &sealed::View) -> Result<Hash> {
    let mut files = Collection::default();
    files.push("manifest".into(), Hash::new(minicbor::to_vec(view)?));
    for (i, file) in view.blobs.iter().enumerate() {
        files.push(i.to_string(), Hash::from_bytes(*file.hash));
    }
    Ok(Hash::new(files.to_blobs().next_back().unwrap()))
}

fn binding(root: &Root, generation: u64, view: &sealed::View) -> Result<Vec<u8>> {
    Ok(serde_json::to_vec(&(
        "owc:collection:v1",
        root.version(),
        generation,
        collection(view)?,
    ))?)
}

impl Replication {
    fn statement_for_root(&self, root: &Root, generation: u64) -> Vec<u8> {
        serde_json::to_vec(&("owc:sealed:v1", Hash::new(self.secret), root, generation)).unwrap()
    }

    pub(super) fn valid_certificate(&self, root: &Root, seal: &Certificate) -> bool {
        root.origin
            .verify(
                &self.statement_for_root(root, seal.generation),
                &seal.signature,
            )
            .is_ok()
    }

    pub(super) fn sign_part(
        &self,
        tree: &Tree,
        generation: u64,
        position: usize,
        view: sealed::View,
    ) -> Result<Entry> {
        let key = self.endpoint.secret_key();
        let root = tree.root.clone();
        ensure!(root.origin == key.public());
        let seal = Certificate {
            generation,
            signature: key.sign(&self.statement_for_root(&root, generation)),
        };
        let mut branch = Vec::new();
        let mut index = position;
        for level in 0..=root.top.as_ref().context("empty sealed tree")?.slot.level {
            index /= tree::WIDTH;
            branch.push(tree.pages[&(level, index as u64)].1.clone());
        }
        let signature = key.sign(&binding(&root, generation, &view)?);
        let proof = serde_json::to_vec(&Proof {
            root,
            seal,
            position,
            branch,
            signature,
        })?
        .into();
        Ok(Entry {
            view,
            generation,
            proof,
        })
    }

    #[cfg(test)]
    pub(in crate::replication) fn sign_wrong_inputs(&self, entry: &Entry) -> Result<Entry> {
        let mut tree = self.branch(entry)?;
        let mut other = owc_store::fingerprint::Fingerprint::default();
        for n in 0..tree.root.revision.ready {
            other.insert([0; 32], *Hash::new(n.to_le_bytes()).as_bytes());
        }
        let value = Hash::from_bytes(other.value());
        tree.root.fingerprints = Some((value, value));
        self.sign_part(&tree, entry.generation, 0, entry.view.clone())
    }

    pub(super) fn branch(&self, entry: &Entry) -> Result<Tree> {
        let Proof {
            root,
            seal,
            position,
            branch,
            signature,
        } = serde_json::from_slice(&entry.proof)?;
        ensure!(
            root.revision.parser == owc_parse::PARSER_VERSION
                && root.site == entry.view.part.site
                && root.source.as_bytes()
                    == &owc_store::parsed_source(root.origin.as_bytes(), root.scope.as_bytes())
                && entry.generation == seal.generation
                && self.valid_certificate(&root, &seal)
        );
        root.origin
            .verify(&binding(&root, entry.generation, &entry.view)?, &signature)?;
        let Some(Page::Parts(parts)) = branch.first() else {
            anyhow::bail!("missing parsed leaf")
        };
        let candidate = tree::part(&entry.view.range);
        ensure!(parts.get(position % tree::WIDTH) == Some(&candidate));
        let mut index = position;
        let mut pages = BTreeMap::new();
        let mut child = None;
        for (level, page) in branch.into_iter().enumerate() {
            if let Some(edge) = child {
                ensure!(
                    matches!(&page,Page::Branch(edges) if edges.get(index%tree::WIDTH)==Some(&edge))
                );
            }
            index /= tree::WIDTH;
            let slot = tree::Slot {
                source: root.source,
                level: level.try_into()?,
                position: index as u64,
            };
            let edge = page.edge(slot)?;
            child = Some(edge.clone());
            pages.insert((slot.level, slot.position), (edge, page));
        }
        ensure!(root.top == child);
        Ok(Tree {
            read: None,
            inputs: None,
            part: entry.view.part.clone(),
            root,
            pages,
            seal: Some(seal),
            held: [(candidate.1.id, entry.clone())].into(),
            pin: None,
        })
    }
}
