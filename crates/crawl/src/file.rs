use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Running,
    Finished,
    Capped,
}

impl State {
    fn as_str(self) -> &'static str {
        match self {
            State::Running => "running",
            State::Finished => "finished",
            State::Capped => "capped",
        }
    }

    fn parse(text: &str) -> Option<State> {
        [State::Running, State::Finished, State::Capped]
            .into_iter()
            .find(|state| state.as_str() == text)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrawlFile {
    pub id: String,
    pub pattern: String,
    pub from: Option<String>,
    pub limit: u64,
    pub state: State,
}

fn crawls_dir(data: &Path) -> PathBuf {
    data.join("crawls")
}

impl CrawlFile {
    pub fn write(&self, data: &Path) -> io::Result<()> {
        let dir = crawls_dir(data);
        if !dir.is_dir() {
            fs::create_dir_all(&dir)?;
            File::open(data)?.sync_all()?;
        }
        let mut text = format!(
            "pattern {}\nlimit {}\nstate {}\n",
            self.pattern,
            self.limit,
            self.state.as_str()
        );
        if let Some(from) = &self.from {
            text.push_str(&format!("from {from}\n"));
        }
        let unfinished = dir.join(format!("{}.tmp", self.id));
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&unfinished)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        fs::rename(&unfinished, dir.join(&self.id))?;
        File::open(&dir)?.sync_all()
    }

    fn read(path: &Path) -> io::Result<CrawlFile> {
        let text = fs::read_to_string(path)?;
        let field = |name: &str| {
            text.lines()
                .find_map(|line| line.strip_prefix(name)?.strip_prefix(' '))
                .map(str::to_owned)
        };
        let damaged = || {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{} cannot be read", path.display()),
            )
        };
        Ok(CrawlFile {
            id: path
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or_else(damaged)?
                .to_owned(),
            pattern: field("pattern").ok_or_else(damaged)?,
            from: field("from"),
            limit: field("limit")
                .and_then(|limit| limit.parse().ok())
                .ok_or_else(damaged)?,
            state: field("state")
                .as_deref()
                .and_then(State::parse)
                .ok_or_else(damaged)?,
        })
    }

    pub fn all(data: &Path) -> io::Result<Vec<CrawlFile>> {
        let dir = crawls_dir(data);
        if !dir.is_dir() {
            return Ok(Vec::new());
        }
        let mut files = Vec::new();
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            if path.extension().is_some_and(|extension| extension == "tmp") {
                fs::remove_file(path)?;
            } else {
                let looks_like_a_crawl = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| {
                        name.split_once('p').is_some_and(|(time, process)| {
                            !time.is_empty()
                                && time.bytes().all(|byte| byte.is_ascii_hexdigit())
                                && !process.is_empty()
                                && process.bytes().all(|byte| byte.is_ascii_digit())
                        })
                    });
                if looks_like_a_crawl {
                    files.push(CrawlFile::read(&path)?);
                }
            }
        }
        files.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(files)
    }
}
