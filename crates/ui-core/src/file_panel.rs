//! The state of an Open or Save panel: the open folder, its entries, the
//! highlighted ones and the way back.
//!
//! Folders are read and created on worker threads, because a card or network
//! drive can take seconds. The UI calls [`FilePanel::poll`] once per frame.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};

use stitch_application::{
    path_name, sort_entries, Choosable, FileService, FolderEntry, SortColumn,
};
use stitch_domain::{CoreError, Places, SaveFormat};

use crate::jobs::Wake;

/// What the panel was opened for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilePanelMode {
    AddImages,
    OpenFolder,
    SaveImage,
    SaveFolder,
}

impl FilePanelMode {
    /// True for the panels that choose where to export to.
    pub fn saves(self) -> bool {
        matches!(self, Self::SaveImage | Self::SaveFolder)
    }

    fn choosable(self) -> Choosable {
        match self {
            Self::AddImages => Choosable::Scans,
            Self::SaveImage => Choosable::AllFiles,
            Self::OpenFolder | Self::SaveFolder => Choosable::FoldersOnly,
        }
    }
}

/// What the user chose in a panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileChoice {
    AddImages(Vec<PathBuf>),
    OpenFolder(PathBuf),
    SaveImage(PathBuf),
    SaveFolder(PathBuf),
}

/// How a click changes the highlighted entries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Highlight {
    Only,
    /// Adds the entry or takes it away.
    Toggle,
    /// Everything from the last click to this one.
    Extend,
}

enum Request {
    List(PathBuf),
    /// Lists a typed folder, or the folder of a typed file.
    GoTo(PathBuf),
    /// Creates a folder with a name in another one and lists it.
    Create(PathBuf, String),
}

struct Listing {
    folder: PathBuf,
    entries: Vec<FolderEntry>,
    /// The typed file to highlight.
    highlight: Option<PathBuf>,
    utc_offset: i64,
}

/// A request that a worker answers.
struct Pending {
    receiver: Receiver<Result<Listing, String>>,
    /// The answer opens another folder.
    moves: bool,
}

pub struct FilePanel {
    files: FileService,
    wake: Wake,
    open: bool,
    mode: FilePanelMode,
    current: PathBuf,
    back: Vec<PathBuf>,
    forward: Vec<PathBuf>,
    entries: Vec<FolderEntry>,
    selected: BTreeSet<PathBuf>,
    /// The visible row of the last click or keyboard move.
    anchor: Option<usize>,
    file_name: String,
    format: SaveFormat,
    search: String,
    sort: SortColumn,
    ascending: bool,
    show_hidden: bool,
    scroll_to: Option<usize>,
    error: Option<String>,
    utc_offset: i64,
    places: Places,
    pending: Option<Pending>,
    pending_places: Option<Receiver<Places>>,
}

impl FilePanel {
    /// A closed panel.
    pub fn new(files: FileService, wake: Wake) -> Self {
        Self {
            current: files.start_folder(),
            files,
            wake,
            open: false,
            mode: FilePanelMode::AddImages,
            back: Vec::new(),
            forward: Vec::new(),
            entries: Vec::new(),
            selected: BTreeSet::new(),
            anchor: None,
            file_name: String::new(),
            format: SaveFormat::Png,
            search: String::new(),
            sort: SortColumn::Name,
            ascending: true,
            show_hidden: false,
            scroll_to: None,
            error: None,
            utc_offset: 0,
            places: Places::default(),
            pending: None,
            pending_places: None,
        }
    }

    /// Opens the panel in `folder`, or where it was open last.
    pub fn open(&mut self, mode: FilePanelMode, folder: Option<PathBuf>, file_name: String) {
        self.mode = mode;
        self.format = SaveFormat::from_path(Path::new(&file_name)).unwrap_or(SaveFormat::Png);
        self.file_name = file_name;
        if let Some(folder) = folder.filter(|folder| *folder != self.current) {
            self.current = folder;
            self.back.clear();
            self.forward.clear();
        }
        self.open = true;
        let files = self.files.clone();
        self.pending_places = Some(self.on_worker(move || files.places()));
        self.show_folder();
    }

    pub fn close(&mut self) {
        self.open = false;
        self.pending = None;
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn mode(&self) -> FilePanelMode {
        self.mode
    }

    /// The open folder.
    pub fn folder(&self) -> &Path {
        &self.current
    }

    pub fn places(&self) -> &Places {
        &self.places
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// True until the entries of the open folder are known.
    pub fn is_loading(&self) -> bool {
        self.pending.is_some()
    }

    /// Seconds to add to the UTC times of the entries.
    pub fn utc_offset(&self) -> i64 {
        self.utc_offset
    }

    // ----- workers -----

    /// Takes the answers of the workers.
    pub fn poll(&mut self) {
        if let Some(Ok(places)) = self.pending_places.as_ref().map(Receiver::try_recv) {
            self.places = places;
        }
        let Some(pending) = &self.pending else {
            return;
        };
        let answer = match pending.receiver.try_recv() {
            Ok(answer) => answer,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("Could not read the folder.".to_owned()),
        };
        self.pending = None;
        match answer {
            Ok(listing) => self.show_listing(listing),
            Err(error) => self.error = Some(error),
        }
    }

    fn show_listing(&mut self, listing: Listing) {
        if listing.folder != self.current {
            self.leave_for(listing.folder);
        }
        self.error = None;
        self.entries = listing.entries;
        self.utc_offset = listing.utc_offset;
        self.sort_entries();
        if let Some(path) = listing.highlight {
            if let Some(row) = self.entries.iter().position(|e| e.item.path == path) {
                self.selected = BTreeSet::from([path]);
                self.anchor = Some(row);
                self.scroll_to = Some(row);
            }
        }
    }

    /// Replaces the request before it, so a folder that the user left before
    /// its entries arrived never shows.
    fn request(&mut self, request: Request) {
        let files = self.files.clone();
        let (choosable, show_hidden) = (self.mode.choosable(), self.show_hidden);
        self.pending = Some(Pending {
            moves: !matches!(request, Request::List(_)),
            receiver: self.on_worker(move || request.answer(&files, choosable, show_hidden)),
        });
    }

    fn on_worker<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Receiver<T> {
        let wake = self.wake.clone();
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(work());
            wake();
        });
        receiver
    }

    // ----- navigation -----

    pub fn can_go_back(&self) -> bool {
        !self.back.is_empty()
    }

    pub fn can_go_forward(&self) -> bool {
        !self.forward.is_empty()
    }

    pub fn go_back(&mut self) {
        if let Some(folder) = self.back.pop() {
            self.forward
                .push(std::mem::replace(&mut self.current, folder));
            self.show_folder();
        }
    }

    pub fn go_forward(&mut self) {
        if let Some(folder) = self.forward.pop() {
            self.back.push(std::mem::replace(&mut self.current, folder));
            self.show_folder();
        }
    }

    pub fn open_folder(&mut self, folder: PathBuf) {
        if folder != self.current {
            self.leave_for(folder);
            self.show_folder();
        }
    }

    /// Opens a typed folder, or the folder of a typed file with the file
    /// highlighted.
    pub fn go_to(&mut self, text: &str) {
        let path = self.files.typed_path(&self.current, text);
        self.request(Request::GoTo(path));
    }

    /// Creates a folder in the open one and opens it.
    pub fn create_folder(&mut self, name: &str) {
        self.request(Request::Create(self.current.clone(), name.to_owned()));
    }

    pub fn toggle_hidden_files(&mut self) {
        self.show_hidden = !self.show_hidden;
        // A folder on its way in keeps its own request.
        if !self.is_moving() {
            self.request(Request::List(self.current.clone()));
        }
    }

    fn leave_for(&mut self, folder: PathBuf) {
        self.back.push(std::mem::replace(&mut self.current, folder));
        self.forward.clear();
        self.clear_entries();
    }

    fn show_folder(&mut self) {
        self.clear_entries();
        self.error = None;
        self.request(Request::List(self.current.clone()));
    }

    fn clear_entries(&mut self) {
        self.entries.clear();
        self.selected.clear();
        self.anchor = None;
        self.scroll_to = None;
        self.search.clear();
    }

    // ----- entries -----

    pub fn search(&self) -> &str {
        &self.search
    }

    /// Shows only the entries with `text` in their name.
    pub fn set_search(&mut self, text: String) {
        self.search = text;
        self.anchor = None;
    }

    /// The rows of the list, in order.
    pub fn rows(&self) -> Vec<&FolderEntry> {
        let needle = self.search.trim().to_lowercase();
        self.entries
            .iter()
            .filter(|entry| needle.is_empty() || entry.name.to_lowercase().contains(&needle))
            .collect()
    }

    pub fn is_highlighted(&self, entry: &FolderEntry) -> bool {
        self.selected.contains(&entry.item.path)
    }

    /// The row to scroll into view, once.
    pub fn take_scroll_to(&mut self) -> Option<usize> {
        self.scroll_to.take()
    }

    /// The column the entries are sorted by, and whether they ascend.
    pub fn sort(&self) -> (SortColumn, bool) {
        (self.sort, self.ascending)
    }

    /// Sorts by `column`, or turns the order around when it already does.
    pub fn sort_by(&mut self, column: SortColumn) {
        self.ascending = self.sort != column || !self.ascending;
        self.sort = column;
        self.sort_entries();
    }

    fn sort_entries(&mut self) {
        sort_entries(&mut self.entries, self.sort, self.ascending);
    }

    /// Highlights the entry in `row`. Only Add Images takes more than one.
    pub fn highlight(&mut self, row: usize, how: Highlight) {
        let rows = self.rows();
        let Some(entry) = rows.get(row).filter(|entry| entry.choosable) else {
            return;
        };
        let path = entry.item.path.clone();
        let file_name = (!entry.item.is_folder).then(|| entry.name.clone());
        let multiple = self.mode == FilePanelMode::AddImages;
        match (how, self.anchor) {
            (Highlight::Extend, Some(anchor)) if multiple => {
                let (low, high) = (anchor.min(row), anchor.max(row));
                self.selected = rows
                    .iter()
                    .take(high + 1)
                    .skip(low)
                    .filter(|entry| entry.choosable && !entry.item.is_folder)
                    .map(|entry| entry.item.path.clone())
                    .collect();
                return;
            }
            (Highlight::Toggle, _) if multiple => {
                if !self.selected.remove(&path) {
                    self.selected.insert(path);
                }
            }
            _ => self.selected = BTreeSet::from([path]),
        }
        self.anchor = Some(row);
        if let Some(name) = file_name.filter(|_| self.mode == FilePanelMode::SaveImage) {
            self.file_name = self.format.name_file(&name);
        }
    }

    /// Moves a single highlight up or down over the entries that can be
    /// chosen.
    pub fn move_highlight(&mut self, step: i32) {
        let choosable: Vec<usize> = self
            .rows()
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.choosable)
            .map(|(row, _)| row)
            .collect();
        if let Some(row) = next_row(&choosable, self.anchor, step) {
            self.highlight(row, Highlight::Only);
            self.scroll_to = Some(row);
        }
    }

    // ----- the choice -----

    pub fn file_name(&self) -> &str {
        &self.file_name
    }

    /// Takes a typed file name. Its extension chooses the format.
    pub fn set_file_name(&mut self, name: String) {
        if let Some(format) = SaveFormat::from_path(Path::new(&name)) {
            self.format = format;
        }
        self.file_name = name;
    }

    pub fn format(&self) -> SaveFormat {
        self.format
    }

    pub fn set_format(&mut self, format: SaveFormat) {
        if format != self.format {
            self.format = format;
            self.file_name = format.name_file(&self.file_name);
        }
    }

    /// The panel is on its way to another folder.
    fn is_moving(&self) -> bool {
        self.pending.as_ref().is_some_and(|pending| pending.moves)
    }

    /// False while the panel moves to another folder, so the default button
    /// never acts on the folder that is still open.
    pub fn can_confirm(&self) -> bool {
        !self.is_moving()
            && match self.mode {
                FilePanelMode::AddImages => !self.selected.is_empty(),
                FilePanelMode::OpenFolder | FilePanelMode::SaveFolder => true,
                FilePanelMode::SaveImage => !self.file_name.trim().is_empty(),
            }
    }

    /// Opens the folder in `row`, or chooses the file in it.
    pub fn activate(&mut self, row: usize) -> Option<FileChoice> {
        let item = self
            .rows()
            .get(row)
            .filter(|entry| entry.choosable)?
            .item
            .clone();
        if item.is_folder {
            self.open_folder(item.path);
            return None;
        }
        match self.mode {
            FilePanelMode::AddImages => Some(FileChoice::AddImages(vec![item.path])),
            FilePanelMode::SaveImage => {
                self.file_name = path_name(&item.path);
                self.confirm()
            }
            FilePanelMode::OpenFolder | FilePanelMode::SaveFolder => None,
        }
    }

    /// The default button. Add opens a highlighted folder instead.
    pub fn confirm(&mut self) -> Option<FileChoice> {
        if !self.can_confirm() {
            return None;
        }
        let folder = self.highlighted_folder();
        match self.mode {
            FilePanelMode::AddImages => match folder {
                Some(folder) => {
                    self.open_folder(folder);
                    None
                }
                None => Some(FileChoice::AddImages(
                    self.selected.iter().cloned().collect(),
                )),
            },
            FilePanelMode::OpenFolder => Some(FileChoice::OpenFolder(
                folder.unwrap_or_else(|| self.current.clone()),
            )),
            FilePanelMode::SaveFolder => Some(FileChoice::SaveFolder(
                folder.unwrap_or_else(|| self.current.clone()),
            )),
            FilePanelMode::SaveImage => {
                match self
                    .files
                    .file_to_save(&self.current, &self.file_name, self.format)
                {
                    Ok(path) => Some(FileChoice::SaveImage(path)),
                    Err(error) => {
                        self.error = Some(error.to_string());
                        None
                    }
                }
            }
        }
    }

    fn highlighted_folder(&self) -> Option<PathBuf> {
        self.entries
            .iter()
            .find(|entry| entry.item.is_folder && self.is_highlighted(entry))
            .map(|entry| entry.item.path.clone())
    }
}

impl Request {
    /// Does the work, on a worker thread.
    fn answer(
        self,
        files: &FileService,
        choosable: Choosable,
        show_hidden: bool,
    ) -> Result<Listing, String> {
        let (folder, highlight) = match self {
            Self::List(folder) => (folder, None),
            Self::GoTo(path) => files
                .typed_folder(path.clone())
                .ok_or_else(|| format!("The folder {} can’t be found.", path.display()))?,
            Self::Create(parent, name) => {
                let folder = files
                    .create_folder(&parent, &name)
                    .map_err(|error| failure("create", &name, error))?;
                (folder, None)
            }
        };
        let entries = files
            .entries(&folder, choosable, show_hidden)
            .map_err(|error| failure("read", &folder.display().to_string(), error))?;
        Ok(Listing {
            folder,
            entries,
            highlight,
            utc_offset: files.utc_offset(),
        })
    }
}

/// Says what went wrong, and names the path only once.
fn failure(action: &str, name: &str, error: CoreError) -> String {
    match error {
        CoreError::Io { message, .. } => format!("Could not {action} {name}: {message}"),
        other => other.to_string(),
    }
}

/// The row `step` rows away from `anchor`, or the first or last one when
/// nothing is highlighted. `rows` holds row numbers in order.
fn next_row(rows: &[usize], anchor: Option<usize>, step: i32) -> Option<usize> {
    let mut forward = rows.iter();
    let mut backward = rows.iter().rev();
    match anchor {
        None if step > 0 => rows.first(),
        None => rows.last(),
        Some(anchor) if step > 0 => forward.find(|row| **row > anchor).or(rows.last()),
        Some(anchor) => backward.find(|row| **row < anchor).or(rows.first()),
    }
    .copied()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant, SystemTime};

    use stitch_domain::{CoreResult, FileRepository, FolderItem};

    use super::*;

    /// Folders in memory. Reads wait while the test holds the lock.
    struct MemoryFiles(Mutex<BTreeMap<PathBuf, Vec<FolderItem>>>);

    impl FileRepository for MemoryFiles {
        fn items_in(&self, folder: &Path) -> CoreResult<Vec<FolderItem>> {
            let folders = self.0.lock().unwrap();
            folders.get(folder).cloned().ok_or_else(|| CoreError::Io {
                path: folder.display().to_string(),
                message: "no such folder".to_owned(),
            })
        }
        fn is_folder(&self, path: &Path) -> bool {
            self.0.lock().unwrap().contains_key(path)
        }
        fn create_folder(&self, folder: &Path) -> CoreResult<()> {
            if self.is_folder(folder) {
                return Err(CoreError::Io {
                    path: folder.display().to_string(),
                    message: "it exists".to_owned(),
                });
            }
            let mut folders = self.0.lock().unwrap();
            folders.insert(folder.to_path_buf(), Vec::new());
            Ok(())
        }
        fn places(&self) -> Places {
            Places {
                favorites: vec!["/scans".into()],
                locations: Vec::new(),
            }
        }
        fn home(&self) -> Option<PathBuf> {
            Some("/scans".into())
        }
        fn start_folder(&self) -> PathBuf {
            "/".into()
        }
        fn utc_offset(&self) -> i64 {
            3600
        }
    }

    fn item(path: &str, is_folder: bool, age: u64, size: u64) -> FolderItem {
        FolderItem {
            path: path.into(),
            is_folder,
            modified: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(age)),
            size,
        }
    }

    fn files() -> Arc<MemoryFiles> {
        Arc::new(MemoryFiles(Mutex::new(BTreeMap::from([
            (
                "/scans".into(),
                vec![
                    item("/scans/roll", true, 1, 0),
                    item("/scans/x.png", false, 2, 5),
                ],
            ),
            (
                "/scans/roll".into(),
                vec![
                    item("/scans/roll/s10.png", false, 1, 30),
                    item("/scans/roll/s9.png", false, 3, 10),
                    item("/scans/roll/notes.txt", false, 2, 20),
                    item("/scans/roll/old", true, 4, 99),
                    item("/scans/roll/.s1.png", false, 5, 1),
                ],
            ),
        ]))))
    }

    fn settle(panel: &mut FilePanel) {
        let start = Instant::now();
        while panel.is_loading() || panel.places().favorites.is_empty() {
            assert!(start.elapsed() < Duration::from_secs(5), "no answer");
            std::thread::sleep(Duration::from_millis(1));
            panel.poll();
        }
    }

    fn opened(mode: FilePanelMode, folder: &str) -> FilePanel {
        let mut panel = FilePanel::new(FileService::new(files()), Arc::new(|| {}));
        panel.open(mode, Some(folder.into()), "FSC_001.jpg".to_owned());
        settle(&mut panel);
        panel
    }

    fn names(panel: &FilePanel) -> Vec<String> {
        panel
            .rows()
            .iter()
            .map(|entry| entry.name.clone())
            .collect()
    }

    fn highlighted(panel: &FilePanel) -> Vec<String> {
        let rows = panel.rows().into_iter();
        rows.filter(|entry| panel.is_highlighted(entry))
            .map(|entry| entry.name.clone())
            .collect()
    }

    const ROLL: [&str; 4] = ["notes.txt", "old", "s9.png", "s10.png"];

    #[test]
    fn a_slow_folder_does_not_hold_up_the_panel() {
        let files = files();
        let wakes = Arc::new(Mutex::new(0));
        let counted = wakes.clone();
        let wake: Wake = Arc::new(move || *counted.lock().unwrap() += 1);
        let mut panel = FilePanel::new(FileService::new(files.clone()), wake);
        assert!(!panel.is_open());

        let slow = files.0.lock().unwrap();
        panel.open(
            FilePanelMode::OpenFolder,
            Some("/scans".into()),
            String::new(),
        );
        panel.poll();
        assert!(panel.is_open() && panel.is_loading() && panel.rows().is_empty());
        // A folder that is left before its entries arrive never shows.
        panel.open_folder("/scans/roll".into());
        drop(slow);
        settle(&mut panel);
        assert_eq!(names(&panel), ROLL);
        assert_eq!(panel.utc_offset(), 3600);
        assert!(*wakes.lock().unwrap() >= 1);
        panel.close();
        assert!(!panel.is_open());
    }

    #[test]
    fn back_and_forward_follow_the_opened_folders() {
        let mut panel = opened(FilePanelMode::OpenFolder, "/scans");
        assert!(!panel.can_go_back() && !panel.can_go_forward());
        assert_eq!(panel.activate(0), None);
        assert!(panel.rows().is_empty(), "no rows of the old folder stay");
        settle(&mut panel);
        assert_eq!(names(&panel), ROLL);
        panel.set_search("s1".to_owned());

        panel.go_back();
        settle(&mut panel);
        assert_eq!(names(&panel), ["roll", "x.png"]);
        assert_eq!(panel.search(), "");
        assert!(panel.can_go_forward() && !panel.can_go_back());
        panel.go_forward();
        settle(&mut panel);
        assert_eq!(panel.folder(), Path::new("/scans/roll"));
        panel.go_back();
        panel.open_folder("/none".into());
        settle(&mut panel);
        assert!(!panel.can_go_forward() && panel.can_go_back());
        assert!(panel.error().is_some());

        // Opening the panel elsewhere starts a new history.
        panel.open(
            FilePanelMode::OpenFolder,
            Some("/scans".into()),
            String::new(),
        );
        assert!(!panel.can_go_back() && panel.error().is_none());
    }

    #[test]
    fn going_to_a_typed_path() {
        let mut panel = opened(FilePanelMode::OpenFolder, "/");
        panel.go_to("~/roll/s9.png");
        assert!(!panel.can_confirm(), "Open must not take the old folder");
        assert_eq!(panel.confirm(), None);
        settle(&mut panel);
        assert_eq!(panel.folder(), Path::new("/scans/roll"));
        assert_eq!(highlighted(&panel), ["s9.png"]);
        assert_eq!(panel.take_scroll_to(), Some(2));
        assert_eq!(panel.take_scroll_to(), None);

        panel.go_to("no/such");
        settle(&mut panel);
        assert!(panel.error().is_some());
        assert_eq!(panel.folder(), Path::new("/scans/roll"));
        assert_eq!(names(&panel), ROLL);
    }

    #[test]
    fn a_new_folder_opens_and_is_chosen() {
        let mut panel = opened(FilePanelMode::SaveFolder, "/scans");
        panel.create_folder("..");
        settle(&mut panel);
        assert!(panel.error().is_some());
        panel.create_folder(" prints ");
        assert!(!panel.can_confirm());
        settle(&mut panel);
        assert_eq!(panel.error(), None);
        assert_eq!(
            panel.confirm(),
            Some(FileChoice::SaveFolder("/scans/prints".into()))
        );

        panel.go_back();
        settle(&mut panel);
        panel.create_folder("prints");
        settle(&mut panel);
        assert!(panel.error().is_some());
        assert_eq!(panel.folder(), Path::new("/scans"));
    }

    #[test]
    fn entries_sort_by_each_column_and_turn_around() {
        let mut panel = opened(FilePanelMode::AddImages, "/scans/roll");
        for (column, order) in [
            (
                SortColumn::Modified,
                ["s10.png", "notes.txt", "s9.png", "old"],
            ),
            (SortColumn::Size, ["old", "s9.png", "notes.txt", "s10.png"]),
            (SortColumn::Kind, ["old", "s9.png", "s10.png", "notes.txt"]),
            (SortColumn::Name, ROLL),
        ] {
            panel.sort_by(column);
            assert_eq!(names(&panel), order, "{column:?}");
            assert_eq!(panel.sort(), (column, true));
        }
        panel.sort_by(SortColumn::Name);
        assert_eq!(panel.sort(), (SortColumn::Name, false));
        assert_eq!(names(&panel), ["s10.png", "s9.png", "old", "notes.txt"]);
        panel.set_search(" S9 ".to_owned());
        assert_eq!(names(&panel), ["s9.png"]);
    }

    #[test]
    fn hidden_files_show_on_request() {
        let mut panel = opened(FilePanelMode::AddImages, "/scans/roll");
        panel.toggle_hidden_files();
        assert_eq!(names(&panel), ROLL, "the rows stay until the new ones come");
        settle(&mut panel);
        assert_eq!(names(&panel).len(), 5);
        // A typed folder still opens when the setting changes on the way.
        panel.go_to("/scans");
        panel.toggle_hidden_files();
        settle(&mut panel);
        assert_eq!(panel.folder(), Path::new("/scans"));
    }

    #[test]
    fn clicks_highlight_scans() {
        let mut panel = opened(FilePanelMode::AddImages, "/scans/roll");
        assert!(!panel.can_confirm());
        panel.highlight(0, Highlight::Only);
        assert!(highlighted(&panel).is_empty(), "text files are no scans");
        panel.highlight(3, Highlight::Only);
        panel.highlight(2, Highlight::Toggle);
        assert_eq!(highlighted(&panel), ["s9.png", "s10.png"]);
        panel.highlight(2, Highlight::Toggle);
        assert_eq!(highlighted(&panel), ["s10.png"]);
        panel.highlight(1, Highlight::Only);
        panel.highlight(3, Highlight::Extend);
        assert_eq!(highlighted(&panel), ["s9.png", "s10.png"]);
        assert_eq!(
            panel.confirm(),
            Some(FileChoice::AddImages(vec![
                "/scans/roll/s10.png".into(),
                "/scans/roll/s9.png".into()
            ]))
        );
        assert_eq!(
            panel.activate(2),
            Some(FileChoice::AddImages(vec!["/scans/roll/s9.png".into()]))
        );

        // Add opens a highlighted folder.
        let mut panel = opened(FilePanelMode::AddImages, "/scans");
        panel.highlight(0, Highlight::Only);
        assert_eq!(panel.confirm(), None);
        assert_eq!(panel.folder(), Path::new("/scans/roll"));
    }

    #[test]
    fn folder_panels_take_one_folder() {
        let mut panel = opened(FilePanelMode::OpenFolder, "/scans/roll");
        assert_eq!(
            panel.confirm(),
            Some(FileChoice::OpenFolder("/scans/roll".into()))
        );
        panel.highlight(2, Highlight::Only);
        assert_eq!(panel.activate(2), None);
        assert!(highlighted(&panel).is_empty());
        panel.highlight(1, Highlight::Toggle);
        assert_eq!(
            panel.confirm(),
            Some(FileChoice::OpenFolder("/scans/roll/old".into()))
        );
    }

    #[test]
    fn the_file_name_and_the_format_follow_each_other() {
        let mut panel = opened(FilePanelMode::SaveImage, "/scans");
        assert_eq!(panel.format(), SaveFormat::Jpeg);
        panel.set_format(SaveFormat::Tiff);
        assert_eq!(panel.file_name(), "FSC_001.tiff");
        panel.set_file_name("lake.webp".to_owned());
        assert_eq!(panel.format(), SaveFormat::WebP);
        panel.set_file_name("lake".to_owned());
        assert_eq!(
            panel.confirm(),
            Some(FileChoice::SaveImage("/scans/lake.webp".into()))
        );
        panel.highlight(1, Highlight::Only);
        assert_eq!(panel.file_name(), "x.webp");
        assert_eq!(
            panel.activate(1),
            Some(FileChoice::SaveImage("/scans/x.webp".into()))
        );
        panel.set_file_name("..".to_owned());
        assert_eq!(panel.confirm(), None);
        assert!(panel.error().is_some());
        panel.set_file_name(" ".to_owned());
        assert!(!panel.can_confirm());
    }

    #[test]
    fn the_keyboard_skips_entries_that_cannot_be_chosen() {
        let rows = [1, 2, 5];
        assert_eq!(next_row(&rows, None, 1), Some(1));
        assert_eq!(next_row(&rows, None, -1), Some(5));
        assert_eq!(next_row(&rows, Some(2), 1), Some(5));
        assert_eq!(next_row(&rows, Some(5), 1), Some(5));
        assert_eq!(next_row(&rows, Some(2), -1), Some(1));
        assert_eq!(next_row(&rows, Some(1), -1), Some(1));
        assert_eq!(next_row(&[], Some(2), 1), None);

        let mut panel = opened(FilePanelMode::AddImages, "/scans/roll");
        panel.move_highlight(1);
        assert_eq!(highlighted(&panel), ["old"]);
        assert_eq!(panel.take_scroll_to(), Some(1));
        panel.move_highlight(1);
        assert_eq!(highlighted(&panel), ["s9.png"]);
    }
}
