use super::*;
use crate::archive::{Bodies, Metadata, Records, compress};
use crate::segment::{SegmentName, archives_in};
use crate::{DocumentsOf, PartFiles};
use minicbor::bytes::ByteVec;
use sha2::{Digest, Sha256};
use std::os::unix::fs::MetadataExt;

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct Blob {
    #[n(0)]
    pub hash: ByteArray<32>,
    #[n(1)]
    pub bytes: u64,
    #[n(2)]
    kind: Kind,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
enum Kind {
    #[n(0)]
    Table(#[n(0)] RowsTable, #[n(1)] RowsFormat, #[n(2)] Option<usize>),
    #[n(1)]
    Input(#[n(0)] SegmentName),
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct View {
    #[n(0)]
    pub part: Part,
    #[n(1)]
    pub range: ParsedRange,
    #[n(2)]
    pub lower: Option<Key>,
    #[n(3)]
    pub upper: Option<Key>,
    #[n(4)]
    pub blobs: Vec<Blob>,
}

#[derive(Clone, Debug, Encode, Decode)]
pub struct Entry {
    #[n(0)]
    pub view: View,
    #[n(1)]
    pub generation: u64,
    #[n(2)]
    pub proof: ByteVec,
}

#[derive(Default, Encode, Decode)]
pub struct Catalog {
    #[n(0)]
    pub active: Vec<Entry>,
    #[n(1)]
    pub pending: Vec<Entry>,
    #[n(2)]
    pub marks: BTreeSet<[u8; 32]>,
    #[n(3)]
    pub observed: u64,
    #[n(4)]
    inputs: Option<BTreeMap<ByteArray<32>, Evidence>>,
}

fn root(dir: &Path, writer: bool) -> PathBuf {
    let area = if writer { "outgoing" } else { "copies" };
    dir.join("index").join(format!("{area}-v{PARSER_VERSION}"))
}

pub fn folder(dir: &Path, writer: bool, source: &[u8; 32]) -> PathBuf {
    root(dir, writer).join(hex(source))
}

pub fn folders(dir: &Path, writer: bool) -> io::Result<Vec<PathBuf>> {
    folders_in(&root(dir, writer))
}

pub fn previous_folders(dir: &Path, writer: bool) -> io::Result<Vec<PathBuf>> {
    let mut result = Vec::new();
    let area = if writer { "outgoing" } else { "copies" };
    for version in 0..PARSER_VERSION {
        result.extend(folders_in(
            &dir.join("index").join(format!("{area}-v{version}")),
        )?);
    }
    Ok(result)
}

fn folders_in(path: &Path) -> io::Result<Vec<PathBuf>> {
    let mut result = Vec::new();
    if path.try_exists()? {
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() && entry.file_name().len() == 64 {
                result.push(entry.path());
            }
        }
    }
    Ok(result)
}

impl Catalog {
    pub fn read(folder: &Path) -> io::Result<Self> {
        let path = folder.join("current");
        if !path.try_exists()? {
            if folder.try_exists()? {
                for item in fs::read_dir(folder)? {
                    if item?.file_name().len() == 64 && !path.try_exists()? {
                        return Err(damaged(&path));
                    }
                }
            }
            return Ok(Self::default());
        }
        minicbor::decode(&checked(&path)?).map_err(|_| damaged(&path))
    }

    pub fn publish(&self, folder: &Path) -> io::Result<()> {
        make_dirs(folder)?;
        let tmp = folder.join("next");
        write(&tmp, self)?;
        sync_dir(folder)?;
        fs::rename(tmp, folder.join("current"))?;
        sync_dir(folder)
    }

    pub fn verified(&self, view: &View) -> io::Result<Option<&Evidence>> {
        let Some(inputs) = &self.inputs else {
            return Ok(None);
        };
        Ok(inputs.get(&view.input_key()?))
    }

    pub fn remember(&mut self, key: ByteArray<32>, inputs: Evidence) -> io::Result<()> {
        let mut live = BTreeSet::new();
        for e in self.active.iter().chain(&self.pending) {
            live.insert(e.view.input_key()?);
        }
        let checked = self.inputs.get_or_insert_default();
        checked.insert(key, inputs);
        checked.retain(|key, _| live.contains(key));
        Ok(())
    }

    pub fn combined(&self) -> io::Result<Evidence> {
        let mut inputs = fingerprint::Builder::default();
        for entry in &self.active {
            let checked = self
                .verified(&entry.view)?
                .ok_or_else(|| corrupt("missing verified parsed inputs".into()))?;
            if checked.count != entry.view.range.captures {
                return Err(corrupt("wrong parsed input count".into()));
            }
            inputs.merge(checked)?;
        }
        Ok(inputs.finish())
    }

    pub fn blobs(&self) -> impl Iterator<Item = &Blob> {
        self.active
            .iter()
            .chain(&self.pending)
            .flat_map(|e| &e.view.blobs)
    }
}

impl Blob {
    pub fn path(&self, folder: &Path) -> PathBuf {
        folder.join(hex(self.hash.as_slice()))
    }

    fn stage(folder: &Path, file: &Path, kind: Kind) -> io::Result<Self> {
        let mut input = File::open(file)?;
        let bytes = input.metadata()?.len();
        let mut hash = blake3::Hasher::new();
        hash.update_reader(&mut input)?;
        let blob = Self {
            hash: (*hash.finalize().as_bytes()).into(),
            bytes,
            kind,
        };
        let target = blob.path(folder);
        if !target.try_exists()? {
            fs::hard_link(file, target)?;
        }
        Ok(blob)
    }
}

impl View {
    pub fn input_key(&self) -> io::Result<ByteArray<32>> {
        Ok((*blake3::hash(&minicbor::to_vec(self).map_err(io::Error::other)?).as_bytes()).into())
    }

    pub fn files(&self, folder: &Path) -> io::Result<PartFiles> {
        self.files_in(folder, folder)
    }

    fn files_in(&self, folder: &Path, stage: &Path) -> io::Result<PartFiles> {
        let mut archives = Vec::new();
        let mut tables = Vec::new();
        let mut docs = None;
        let mut count = 0;
        let mut parsed_bytes = 0;
        for blob in &self.blobs {
            let mut path = blob.path(stage);
            if stage != folder && !path.try_exists()? {
                path = blob.path(folder);
            }
            if fs::metadata(&path)?.len() != blob.bytes {
                return Err(damaged(&path));
            }
            match &blob.kind {
                Kind::Table(table, format, rows) => {
                    if matches!(format, RowsFormat::Open(_)) {
                        return Err(damaged(&path));
                    }
                    let file = RowsFile {
                        path,
                        table: *table,
                        format: *format,
                        bytes: blob.bytes,
                        rows: *rows,
                        slice: None,
                    };
                    parsed_bytes += blob.bytes;
                    if *table == RowsTable::Documents && docs.replace(file.clone()).is_some() {
                        return Err(damaged(folder));
                    }
                    tables.push(file);
                }
                Kind::Input(name) => {
                    if name.first != 1 || name.last == 0 || name.last > blob.bytes {
                        return Err(damaged(&path));
                    }
                    count += name.last;
                    archives.push(DocumentsOf {
                        archive: Archive {
                            name: name.clone(),
                            path,
                            length: None,
                            standalone: true,
                        },
                        files: docs.take().into_iter().collect(),
                        through: name.last,
                    });
                }
            }
        }
        if docs.is_some()
            || count == 0
            || count != self.range.captures
            || parsed_bytes != self.range.bytes
        {
            return Err(damaged(folder));
        }
        Ok(PartFiles {
            part: self.part.clone(),
            archives,
            ranges: vec![tables],
            parsed_bytes,
        })
    }

    pub fn verify(&self, folder: &Path) -> io::Result<()> {
        self.verify_update(folder, folder, &Catalog::default(), None)
    }

    pub fn verify_update(
        &self,
        folder: &Path,
        stage: &Path,
        prior: &Catalog,
        mut inputs: Option<&mut fingerprint::Builder>,
    ) -> io::Result<()> {
        let files = self.files_in(folder, stage)?;
        let known: HashMap<_, _> = prior.blobs().map(|b| (*b.hash, b)).collect();
        let reused: HashSet<_> = self
            .blobs
            .iter()
            .filter(|b| known.get(&*b.hash) == Some(b))
            .map(|b| b.path(folder))
            .collect();
        let mut ids = HashSet::new();
        let mut documents = HashSet::new();
        let mut bounds: Option<(Key, Key)> = None;
        for of in files.archives {
            let mut expected = HashSet::new();
            let bodies = if reused.contains(&of.archive.path) {
                Bodies::None
            } else {
                Bodies::All
            };
            let mut input = Records::open(&self.part, &of.archive, bodies)?;
            while let Some(row) = input.read()? {
                if let Some(inputs) = &mut inputs {
                    inputs.record(&self.part, &row.record, row.capture_id);
                }
                let capture = Capture::new(&row)?;
                let id = capture.id()?;
                if !ids.insert(id.clone()) {
                    return Err(damaged(folder));
                }
                if capture.document {
                    expected.insert(id);
                }
                let key = capture.key;
                let (lo, hi) = bounds.get_or_insert_with(|| (key.clone(), key.clone()));
                if key < *lo {
                    *lo = key;
                } else if key > *hi {
                    *hi = key;
                }
            }
            for doc in of.files {
                each_id(&doc, reused.contains(&doc.path), |id| {
                    if !expected.remove(id) {
                        return Err(damaged(&doc.path));
                    }
                    documents.insert(id.to_owned());
                    Ok(())
                })?;
            }
            if !expected.is_empty() {
                return Err(damaged(folder));
            }
        }
        for table in files
            .ranges
            .iter()
            .flatten()
            .filter(|f| f.table != RowsTable::Documents)
        {
            each_id(table, reused.contains(&table.path), |id| {
                if !documents.contains(id) {
                    return Err(damaged(&table.path));
                }
                Ok(())
            })?;
        }
        if bounds.as_ref() != Some(&(self.range.first.clone(), self.range.last.clone()))
            || self.lower.as_ref().is_some_and(|k| self.range.first < *k)
            || self.upper.as_ref().is_some_and(|k| self.range.last >= *k)
        {
            return Err(damaged(folder));
        }
        Ok(())
    }
}

fn each_id(
    file: &RowsFile,
    only_ids: bool,
    mut take: impl FnMut(&str) -> io::Result<()>,
) -> io::Result<()> {
    let projection = only_ids.then_some([0].as_slice());
    for batch in read_rows_batches(file, projection, 4096)? {
        let batch = batch?;
        let ids = ids_of(&batch)?;
        for id in ids.iter() {
            take(id.ok_or_else(|| damaged(&file.path))?)?;
        }
    }
    Ok(())
}

struct Input {
    path: PathBuf,
    count: u64,
    hash: Sha256,
}

impl Input {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            count: 0,
            hash: Sha256::new(),
        }
    }

    fn add(
        &mut self,
        part: &Part,
        row: Stored,
        reserve: &mut impl FnMut(u64) -> io::Result<()>,
    ) -> io::Result<()> {
        self.count += 1;
        self.hash.update(row.capture_id);
        let mut meta = Metadata::signed(row.record.encode(), row.signature);
        meta.part = part.to_string();
        meta.sequence = self.count;
        let mut bytes = Vec::new();
        meta.write_rows(&mut bytes, &compress(row.document.as_deref())?)?;
        reserve(bytes.len() as u64)?;
        File::options()
            .create(true)
            .append(true)
            .open(&self.path)?
            .write_all(&bytes)
    }

    fn finish(self, folder: &Path) -> io::Result<Blob> {
        File::open(&self.path)?.sync_all()?;
        let name = SegmentName {
            first: 1,
            last: self.count,
            id: self.hash.finalize().into(),
        };
        Blob::stage(folder, &self.path, Kind::Input(name))
    }
}

fn complete_files(
    files: Vec<RowsFile>,
    folder: &Path,
    reserve: &mut impl FnMut(u64) -> io::Result<()>,
) -> io::Result<(Vec<RowsFile>, HashSet<String>)> {
    let (open, sealed): (Vec<_>, Vec<_>) = files
        .into_iter()
        .partition(|f| matches!(f.format, RowsFormat::Open(_)));
    let mut excluded = HashSet::new();
    if !sealed.is_empty() {
        for file in &open {
            each_id(file, true, |id| {
                excluded.insert(id.to_owned());
                Ok(())
            })?;
        }
    }
    if excluded.is_empty() {
        return Ok((sealed, excluded));
    }
    let mut complete = Vec::new();
    let mut mixed = Streams::new(0);
    for file in sealed {
        let mut keep = false;
        let mut drop = false;
        each_id(&file, true, |id| {
            if excluded.contains(id) {
                drop = true;
            } else {
                keep = true;
            }
            Ok(())
        })?;
        if !drop {
            complete.push(file);
            continue;
        }
        if !keep {
            continue;
        }
        for batch in read_rows_batches(&file, None, 8192)? {
            let batch = batch?;
            let ids = ids_of(&batch)?;
            let mut start = 0;
            for i in 0..=ids.len() {
                if i == ids.len() || excluded.contains(ids.value(i)) {
                    if i > start {
                        mixed.append_checked(
                            folder,
                            file.table,
                            &batch.slice(start, i - start),
                            1,
                            RowsFormat::Arrow,
                            &mut *reserve,
                        )?;
                    }
                    start = i + 1;
                }
            }
        }
    }
    mixed.sync(folder)?;
    for file in mixed.files {
        complete.push(file.snapshot(folder)?);
    }
    Ok((complete, excluded))
}

impl Range {
    fn sealed_mark(&self, upper: Option<&Key>) -> io::Result<[u8; 32]> {
        let mut hash = blake3::Hasher::new();
        hash.update(
            &minicbor::to_vec((&self.lower, upper, &self.pieces)).map_err(io::Error::other)?,
        );
        if let Some(streams) = &self.streams {
            hash.update(&streams.id.to_be_bytes());
            let mut documents = 0;
            for file in &streams.files {
                documents += file.documents.iter().map(|(_, n)| n).sum::<usize>();
                if !matches!(file.format, RowsFormat::Open(_)) {
                    hash.update(&minicbor::to_vec(file).map_err(io::Error::other)?);
                }
            }
            let empty = streams
                .count
                .checked_sub(documents)
                .ok_or_else(|| corrupt("wrong parsed capture count".into()))?;
            hash.update(&empty.to_be_bytes());
        }
        Ok(*hash.finalize().as_bytes())
    }
}

enum Group {
    Existing(Vec<Blob>),
    New(Option<RowsFile>, Option<Box<Input>>),
}

fn existing(view: &View, file: &RowsFile, folder: &Path) -> io::Result<Option<Group>> {
    let meta = file.path.metadata()?;
    for (i, blob) in view.blobs.iter().enumerate() {
        if blob.kind != Kind::Table(file.table, file.format, file.rows) || file.bytes != blob.bytes
        {
            continue;
        }
        let old = blob.path(folder).metadata()?;
        if old.dev() == meta.dev() && old.ino() == meta.ino() {
            let end = i + 1 + usize::from(file.table == RowsTable::Documents);
            let files = view.blobs.get(i..end).ok_or_else(|| damaged(folder))?;
            return Ok(Some(Group::Existing(files.to_vec())));
        }
    }
    Ok(None)
}

pub struct Export {
    pub published: Published,
    pub marks: BTreeSet<[u8; 32]>,
    pub views: Vec<View>,
}

pub fn export(
    dir: &Path,
    part: &Part,
    previous: &Catalog,
    stage: &Path,
    memory: u64,
    mut reserve: impl FnMut(u64) -> io::Result<()>,
) -> io::Result<Option<Export>> {
    let index = Index::load(dir, part)?;
    let folder = stage.parent().ok_or_else(|| damaged(stage))?;
    let mut marks = BTreeSet::new();
    let mut changed = BTreeSet::new();
    let mut working = 0u64;
    for (at, range) in index.ranges.iter().enumerate() {
        let mark = range.sealed_mark(index.ranges.get(at + 1).and_then(|r| r.lower.as_ref()))?;
        marks.insert(mark);
        if !previous.marks.contains(&mark) {
            changed.insert(at);
            working = working
                .saturating_add((range.count() as u64).saturating_mul(512))
                .saturating_add(
                    range
                        .streams
                        .as_ref()
                        .map_or(0, |s| s.capture_bytes.saturating_mul(2)),
                )
                .saturating_add(range.bytes());
        }
    }
    if previous.marks == marks {
        return Ok(None);
    }
    if working > memory {
        return Err(io::Error::other("not enough memory to export parsed parts"));
    }
    reserve(32)?;
    let archives = archives_in(&dir.join("parts").join(part.dir()))?;
    let committed = archives.last().map_or(0, |a| a.name.last);
    let ready = index.ranges.iter().map(|r| r.count() as u64).sum();
    let mut published = index.published(dir, part, committed, ready)?;
    let mut descriptions = std::mem::take(&mut published.ranges).into_iter();
    let mut views = Vec::new();
    let mut groups = Vec::new();
    let mut wanted = HashMap::new();
    let mut needed = HashSet::new();
    for (at, range) in index
        .ranges
        .iter()
        .enumerate()
        .filter(|(_, r)| r.count() > 0)
    {
        let mut description = descriptions.next().unwrap();
        let prior = previous
            .active
            .iter()
            .find(|e| e.view.range.id == description.id);
        if !changed.contains(&at) {
            if let Some(e) = prior {
                let mut view = e.view.clone();
                view.lower = range.lower.clone();
                views.push(view);
                groups.push(None);
            }
            continue;
        }
        let mut captures = Vec::new();
        let mut files = Vec::new();
        for piece in &range.pieces {
            captures.extend(
                piece
                    .captures(&index.root)?
                    .into_iter()
                    .map(|v| (piece.archive, v)),
            );
            files.extend(piece.files(&index.root)?);
        }
        if let Some(streams) = &range.streams {
            let folder = streams.folder(&index.root);
            streams.each_capture(&folder, |archive, capture| {
                captures.push((archive, capture));
                Ok(())
            })?;
            for file in &streams.files {
                files.push(file.snapshot(&folder)?);
            }
        }
        let work = stage.join(at.to_string());
        fs::create_dir(&work)?;
        let (files, excluded) = complete_files(files, &work, &mut reserve)?;
        captures.retain(|(_, v)| {
            !v.document || (!files.is_empty() && v.id().is_ok_and(|id| !excluded.contains(&id)))
        });
        if captures.is_empty() {
            continue;
        }
        let mut inputs = Vec::new();
        for (i, file) in files.into_iter().enumerate() {
            if let Some(e) = prior
                && let Some(group) = existing(&e.view, &file, folder)?
            {
                inputs.push(group);
                continue;
            }
            let group = if file.table == RowsTable::Documents {
                let mut count = 0;
                each_id(&file, true, |id| {
                    if wanted
                        .insert(id.to_owned(), (views.len(), inputs.len()))
                        .is_some()
                    {
                        return Err(damaged(&file.path));
                    }
                    count += 1;
                    Ok(())
                })?;
                if count == 0 {
                    continue;
                }
                Some(Box::new(Input::new(work.join(format!("doc{i}")))))
            } else {
                None
            };
            inputs.push(Group::New(Some(file), group));
        }
        let mut empty = false;
        for (archive, capture) in &captures {
            if !capture.document {
                empty = true;
                wanted.insert(capture.id()?, (views.len(), inputs.len()));
            }
            if wanted.contains_key(&capture.id()?) {
                needed.insert(*archive);
            }
        }
        if empty {
            inputs.push(Group::New(
                None,
                Some(Box::new(Input::new(work.join("empty")))),
            ));
        }
        if description.captures != captures.len() as u64 {
            let summary = Summary::extend(None, captures.iter().map(|(_, capture)| capture))?;
            description.first = summary.first;
            description.last = summary.last;
            description.sites = summary.sites;
            description.sites.insert(part.site.clone());
            description.captures = captures.len() as u64;
            description.version = *summary.digest;
        }
        groups.push(Some(inputs));
        views.push(View {
            part: part.clone(),
            range: description,
            lower: range.lower.clone(),
            upper: index.ranges.get(at + 1).and_then(|r| r.lower.clone()),
            blobs: Vec::new(),
        });
    }
    for archive in archives
        .into_iter()
        .filter(|a| needed.contains(&a.name.first))
    {
        let mut records = Records::open(part, &archive, Bodies::None)?;
        let mut bodies = Records::open(part, &archive, Bodies::All)?;
        while !wanted.is_empty() {
            let cursor = records.cursor.clone();
            let Some(mut row) = records.read()? else {
                break;
            };
            if let Some((i, j)) = wanted.remove(&hex(&row.capture_id)) {
                if row.record.fingerprint.is_some() {
                    let size = row.record.byte_length.unwrap_or(owc_body::MAX_BODY);
                    if working.saturating_add(size.saturating_mul(3)) > memory {
                        return Err(io::Error::other(
                            "not enough memory to export document text",
                        ));
                    }
                    bodies.resume(&cursor)?;
                    row = bodies.read()?.ok_or_else(|| damaged(&archive.path))?;
                }
                let Group::New(_, Some(input)) = &mut groups[i].as_mut().unwrap()[j] else {
                    return Err(damaged(&index.head));
                };
                input.add(part, row, &mut reserve)?;
            }
        }
    }
    if !wanted.is_empty() {
        return Err(damaged(&index.head));
    }
    published.ready = 0;
    let mut upper = None;
    for view in views.iter_mut().rev() {
        view.upper = upper;
        upper = view.lower.clone();
    }
    if let Some(first) = views.first_mut() {
        first.lower = None;
    }
    for (view, inputs) in views.iter_mut().zip(groups) {
        if let Some(inputs) = inputs {
            view.range.bytes = 0;
            for group in inputs {
                match group {
                    Group::Existing(blobs) => {
                        view.range.bytes += blobs[0].bytes;
                        view.blobs.extend(blobs);
                    }
                    Group::New(file, input) => {
                        if let Some(file) = file {
                            let blob = Blob::stage(
                                stage,
                                &file.path,
                                Kind::Table(file.table, file.format, file.rows),
                            )?;
                            view.range.bytes += blob.bytes;
                            view.blobs.push(blob);
                        }
                        if let Some(input) = input {
                            view.blobs.push(input.finish(stage)?);
                        }
                    }
                }
            }
            view.verify_update(folder, stage, previous, None)?;
        }
        published.ready += view.range.captures;
        published.ranges.push(view.range.clone());
    }
    if published.ready < committed {
        published.inputs = None;
        published.pending_sites = None;
    }
    Ok(Some(Export {
        published,
        marks,
        views,
    }))
}
