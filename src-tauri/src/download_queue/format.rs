use std::collections::HashMap;

use super::*;

#[derive(Serialize, Deserialize)]
struct QueueBook {
    root: PathBuf,
    comic: Arc<Comic>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct CompactQueue {
    version: u32,
    books: Vec<QueueBook>,
    tasks: Vec<StoredDownload<usize>>,
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(super) enum QueueDocument {
    Shared(CompactQueue),
    Legacy(QueueFile),
}

impl<C> StoredDownload<C> {
    fn map_comic<D>(self, map: impl FnOnce(C) -> D) -> StoredDownload<D> {
        StoredDownload {
            settings: self.settings,
            archive_on_completion: self.archive_on_completion,
            snapshot: self.snapshot.map_comic(map),
        }
    }
}

impl<C> DownloadTaskSnapshot<C> {
    pub(super) fn map_comic<D>(self, map: impl FnOnce(C) -> D) -> DownloadTaskSnapshot<D> {
        let s = self;
        DownloadTaskSnapshot {
            comic: map(s.comic),
            task_id: s.task_id,
            revision: s.revision,
            state: s.state,
            chapter_info: s.chapter_info,
            downloaded_img_count: s.downloaded_img_count,
            total_img_count: s.total_img_count,
            error_message: s.error_message,
            stage: s.stage,
            failure: s.failure,
            attempts: s.attempts,
            image_failures: s.image_failures,
        }
    }
}

/// Preserve distinct metadata revisions of the same title, including compact Done history.
#[derive(Default)]
struct BookTable {
    books: Vec<QueueBook>,
    by_title: HashMap<(PathBuf, i64), Vec<usize>>,
}

impl BookTable {
    fn intern(&mut self, root: &Path, comic: Arc<Comic>) -> usize {
        let candidates = self
            .by_title
            .entry((root.to_owned(), comic.id))
            .or_default();
        for &index in candidates.iter() {
            let other = &self.books[index].comic;
            if Arc::ptr_eq(other, &comic) || other == &comic {
                return index;
            }
        }
        let index = self.books.len();
        self.books.push(QueueBook {
            root: root.to_owned(),
            comic,
        });
        candidates.push(index);
        index
    }
}

impl QueueDocument {
    pub(super) fn entries(self) -> anyhow::Result<Vec<StoredDownload>> {
        match self {
            Self::Legacy(file) => {
                let mut entries = file.restorable_entries()?;
                let mut table = BookTable::default();
                for entry in &mut entries {
                    let idx =
                        table.intern(&entry.settings.download_dir, entry.snapshot.comic.clone());
                    entry.snapshot.comic = table.books[idx].comic.clone();
                }
                Ok(entries)
            }
            Self::Shared(file) => {
                ensure!(
                    file.version == QUEUE_FORMAT_VERSION,
                    "下载队列版本 {} 不受支持",
                    file.version
                );
                let mut tasks = Vec::with_capacity(file.tasks.len());
                for task in file.tasks {
                    let book = file
                        .books
                        .get(task.snapshot.comic)
                        .context("队列引用了不存在的作品")?;
                    ensure!(
                        book.root == task.settings.download_dir,
                        "队列任务与作品的书库目录不一致"
                    );
                    tasks.push(task.map_comic(|_| book.comic.clone()));
                }
                validate_entries(tasks)
            }
        }
    }
}

pub(super) fn build_queue_file(entries: &IndexMap<i64, StoredDownload>) -> CompactQueue {
    let mut table = BookTable::default();
    let tasks = entries
        .values()
        .filter(|entry| should_persist(&entry.snapshot))
        .cloned()
        .map(compact_finished)
        .map(|entry| {
            let index = table.intern(&entry.settings.download_dir, entry.snapshot.comic.clone());
            entry.map_comic(|_| index)
        })
        .collect();
    CompactQueue {
        version: QUEUE_FORMAT_VERSION,
        books: table.books,
        tasks,
    }
}
