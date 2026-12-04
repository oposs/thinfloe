//! Tiles: where they come from, how a user file may change them, and what
//! keeps one bad file in a restored home from making the machine unusable.

use crate::bounded;
use crate::desktop::{self, Entry};
use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// At most this many user files are read. The cap is in the spec.
pub const MAX_USER_FILES: usize = 32;
/// The shipped directory is ours, but it goes through the same reader.
pub const MAX_SHIPPED_FILES: usize = 64;
/// Directory entries looked at before giving up, so a directory holding
/// 200000 files cannot stall the grid.
pub const MAX_DIR_ENTRIES: usize = 4096;
/// A tile file larger than this is not a tile file.
pub const MAX_FILE_BYTES: u64 = 64 * 1024;
/// Name, Comment and the add-on source line's parts are cut to this many
/// characters. A 60 KB Name would otherwise be laid out and rasterised on
/// every frame.
pub const MAX_TEXT_CHARS: usize = 120;
/// An `Icon=` is a name or a path and is never drawn as text, so the text
/// limit does not apply; a path longer than PATH_MAX names no file.
pub const MAX_ICON_BYTES: usize = 4096;

/// What a tile does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Run,
    SaveHome,
    Logout,
    Reboot,
    Poweroff,
    /// The Settings screen, with the add-ons.
    Settings,
    /// The Upgrade screen: write or upgrade a stick.
    Upgrade,
    /// Eject the sticks and cards the automount keeps mounted.
    Eject,
}

impl Action {
    pub fn parse(value: Option<&str>) -> Result<Action, String> {
        match value {
            None | Some("run") => Ok(Action::Run),
            Some("save-home") => Ok(Action::SaveHome),
            Some("logout") => Ok(Action::Logout),
            Some("reboot") => Ok(Action::Reboot),
            Some("poweroff") => Ok(Action::Poweroff),
            Some("settings") => Ok(Action::Settings),
            Some("upgrade") => Ok(Action::Upgrade),
            Some("eject") => Ok(Action::Eject),
            Some(other) => Err(format!("unknown action '{other}'")),
        }
    }

    /// The status the menu exits with once this action is done, for the
    /// actions that end the menu. The menu saves the home itself before it
    /// exits, so thinfloe-session saves on none of them; it reboots on 10 and
    /// powers off on 11. Any other status thinfloe-menu exits with is a failure.
    pub fn exit_code(self) -> Option<i32> {
        match self {
            Action::Logout => Some(0),
            Action::Reboot => Some(10),
            Action::Poweroff => Some(11),
            Action::Run | Action::SaveHome | Action::Settings | Action::Upgrade | Action::Eject => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    Shipped,
    /// A user file of the same name changed Name, Comment or Icon. `ignored`
    /// lists the keys it set that only the shipped file may set.
    Reworded {
        ignored: Vec<String>,
    },
    User,
}

impl Origin {
    /// "reworded; ignored: Exec, X-TF-Multiple" for a user file that
    /// reworded a shipped tile; `None` for any other origin.
    pub fn reworded_text(&self) -> Option<String> {
        match self {
            Origin::Reworded { ignored } if ignored.is_empty() => Some("reworded".to_string()),
            Origin::Reworded { ignored } => Some(format!("reworded; ignored: {}", ignored.join(", "))),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tile {
    pub file: String,
    pub name: String,
    pub comment: Option<String>,
    pub icon: Option<String>,
    pub action: Action,
    pub argv: Vec<String>,
    pub terminal: bool,
    pub save_on_exit: bool,
    /// Whether the tile may run again while a copy of it still runs.
    pub multiple: bool,
    pub origin: Origin,
    /// Set when the tile cannot be used. The grid draws it disabled with
    /// this text on it.
    pub problem: Option<String>,
    /// Shown on the tile without disabling it.
    pub note: Option<String>,
    /// The tile has source keys: the program comes from an add-on that the
    /// user may not have ticked, so a missing program is not a defect.
    pub addon: bool,
    /// Where an add-on comes from, as the Settings screen shows it.
    pub source: Option<String>,
}

impl Tile {
    fn broken(file: &str, origin: Origin, why: String) -> Tile {
        Tile {
            file: file.to_string(),
            name: file.trim_end_matches(".desktop").to_string(),
            comment: None,
            icon: None,
            action: Action::Run,
            argv: Vec::new(),
            terminal: false,
            save_on_exit: false,
            multiple: false,
            origin,
            problem: Some(why),
            note: None,
            addon: false,
            source: None,
        }
    }

    pub fn usable(&self) -> bool {
        self.problem.is_none()
    }
}

/// One file as read from a tile directory.
#[derive(Debug, Clone)]
pub struct SourceFile {
    pub name: String,
    pub entry: Result<Entry, String>,
}

/// The files of one directory plus anything worth telling the user about
/// how it was read.
#[derive(Debug, Default)]
pub struct SourceDir {
    pub files: Vec<SourceFile>,
    pub notes: Vec<String>,
}

/// Read `*.desktop` files from `dir`, bounded in every direction: a missing
/// directory is empty, a symlink or regular file in its place is refused,
/// at most `MAX_DIR_ENTRIES` entries are looked at, at most `cap` files are
/// read, and only regular files no larger than `MAX_FILE_BYTES` are opened.
/// `label` is how the notes name the directory.
pub fn read_dir_bounded(dir: &Path, cap: usize, label: &str) -> SourceDir {
    read_entries(dir, cap, label, ".desktop", "tile", desktop::parse)
}

/// `read_dir_bounded` for files ending in `ext`, each parsed by `parse`;
/// `what` names one file in the notes ("tile", "status").
pub fn read_entries(
    dir: &Path,
    cap: usize,
    label: &str,
    ext: &str,
    what: &str,
    parse: fn(&str) -> Result<Entry, String>,
) -> SourceDir {
    let mut out = SourceDir::default();
    match fs::symlink_metadata(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return out,
        Err(e) => {
            out.notes.push(format!("{label} cannot be read: {e}"));
            return out;
        }
        Ok(m) if !m.file_type().is_dir() => {
            out.notes.push(format!("{label} is not a directory, so it was ignored"));
            return out;
        }
        Ok(_) => {}
    }
    let iter = match fs::read_dir(dir) {
        Ok(i) => i,
        Err(e) => {
            out.notes.push(format!("{label} cannot be read: {e}"));
            return out;
        }
    };
    let mut names = Vec::new();
    let mut scanned = 0usize;
    for entry in iter {
        scanned += 1;
        if scanned > MAX_DIR_ENTRIES {
            out.notes.push(format!(
                "{label} holds more than {MAX_DIR_ENTRIES} entries; only the first {MAX_DIR_ENTRIES} were looked at"
            ));
            break;
        }
        let Ok(entry) = entry else { continue };
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if name.ends_with(ext) && !name.starts_with('.') {
            names.push(name);
        }
    }
    names.sort();
    if names.len() > cap {
        out.notes.push(format!(
            "{label} has {} {what} files; only the first {cap} are shown",
            names.len()
        ));
        names.truncate(cap);
    }
    for name in names {
        let entry = read_file_bounded(&dir.join(&name)).and_then(|t| parse(&t));
        out.files.push(SourceFile { name, entry });
    }
    out
}

fn read_file_bounded(path: &Path) -> Result<String, String> {
    // Tile files never follow symlinks; see bounded::read_bounded.
    let bytes = bounded::read_bounded(path, MAX_FILE_BYTES, false)?;
    String::from_utf8(bytes).map_err(|_| "not UTF-8 text".to_string())
}

/// `X-TF-<suffix>`, else the old `X-DBRRG-<suffix>` that tile files in a
/// home saved before the rename may still carry. The new key wins.
fn tf_key<'a>(entry: &'a Entry, suffix: &str) -> Option<&'a str> {
    entry
        .get(&format!("X-TF-{suffix}"))
        .or_else(|| entry.get(&format!("X-DBRRG-{suffix}")))
}

fn flag(entry: &Entry, suffix: &str) -> bool {
    tf_key(entry, suffix) == Some("true")
}

/// The value of `key` on one line and trimmed, `None` when it is empty.
fn one_line(entry: &Entry, key: &str) -> Option<String> {
    // A tile draws each text as one line. A `\n` escape or other control
    // character becomes a space, so one file cannot paint text down over
    // the rows below.
    let v: String = entry
        .get(key)?
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let v = v.trim();
    (!v.is_empty()).then(|| v.to_string())
}

/// A text the menu draws, cut to `MAX_TEXT_CHARS`.
fn non_empty(entry: &Entry, key: &str) -> Option<String> {
    one_line(entry, key).map(|v| v.chars().take(MAX_TEXT_CHARS).collect())
}

/// The `Icon=` value whole: a cut path names another file or none. A value
/// longer than `MAX_ICON_BYTES` is no icon, and the tile draws its letter.
fn icon(entry: &Entry) -> Option<String> {
    one_line(entry, "Icon").filter(|v| v.len() <= MAX_ICON_BYTES)
}

/// Build a tile from one parsed file. `user` restricts the action to `run`.
fn tile_from(file: &str, entry: &Entry, origin: Origin) -> Tile {
    let user = origin == Origin::User;
    let Some(name) = non_empty(entry, "Name") else {
        return Tile::broken(file, origin, format!("{file} has no Name"));
    };
    let action = match Action::parse(tf_key(entry, "Action")) {
        Ok(a) => a,
        Err(e) => return Tile::broken(file, origin, format!("{file}: {e}")),
    };
    if user && action != Action::Run {
        let named = tf_key(entry, "Action").unwrap_or_default();
        return Tile::broken(
            file,
            origin,
            format!("{file}: a tile of your own may only use the run action, not '{named}'"),
        );
    }
    let mut argv = Vec::new();
    if action == Action::Run {
        match entry.get("Exec").map(desktop::split_exec) {
            Some(Ok(a)) => argv = a,
            Some(Err(e)) => return Tile::broken(file, origin, format!("{file}: {e}")),
            None => return Tile::broken(file, origin, format!("{file} has no Exec")),
        }
    }
    Tile {
        file: file.to_string(),
        name,
        comment: non_empty(entry, "Comment"),
        icon: icon(entry),
        action,
        argv,
        terminal: action == Action::Run && entry.get("Terminal") == Some("true"),
        // Ignored unless the action is run: the other actions have no
        // program, and save-home would save twice.
        save_on_exit: action == Action::Run && flag(entry, "Save-On-Exit"),
        // Only a program can run twice; the other actions are one at a time.
        multiple: action == Action::Run && flag(entry, "Multiple"),
        origin,
        problem: None,
        note: None,
        addon: entry.has_key_prefix("X-TF-Source-"),
        source: source_text(entry),
    }
}

/// The source of an add-on in one line: `apt · <uri> <suite> · <package>`,
/// the page, or the fixed address.
fn source_text(entry: &Entry) -> Option<String> {
    if let Some(apt) = non_empty(entry, "X-TF-Source-Apt") {
        let repo: Vec<&str> = apt.split_whitespace().take(2).collect();
        let package = non_empty(entry, "X-TF-Source-Package").unwrap_or_default();
        return Some(format!("apt · {} · {package}", repo.join(" ")));
    }
    non_empty(entry, "X-TF-Source-Page").or_else(|| non_empty(entry, "X-TF-Source-URL"))
}

/// Keys only a shipped file may set. A user file that rewords a shipped tile
/// and sets one of them still rewords it; the key is named on the tile.
const SHIPPED_ONLY_KEYS: [&str; 16] = [
    "Exec",
    "Terminal",
    "X-TF-Action",
    "X-TF-Save-On-Exit",
    "X-TF-Multiple",
    "X-DBRRG-Action",
    "X-DBRRG-Save-On-Exit",
    "X-DBRRG-Multiple",
    "X-TF-Source-Apt",
    "X-TF-Source-Package",
    "X-TF-Source-Key",
    "X-TF-Source-URL",
    "X-TF-Source-Page",
    "X-TF-Source-Pattern",
    "X-TF-Source-Format",
    "X-TF-Source-Config",
];

fn reword(mut tile: Tile, user: &SourceFile) -> Tile {
    match &user.entry {
        Err(e) => {
            tile.note = Some(format!(
                "your {} could not be read ({e}); the shipped text is shown",
                user.name
            ));
            tile
        }
        Ok(entry) => {
            if let Some(name) = non_empty(entry, "Name") {
                tile.name = name;
            }
            if let Some(comment) = non_empty(entry, "Comment") {
                tile.comment = Some(comment);
            }
            if let Some(icon) = icon(entry) {
                tile.icon = Some(icon);
            }
            let ignored: Vec<String> = SHIPPED_ONLY_KEYS
                .iter()
                .filter(|k| entry.get(k).is_some())
                .map(|k| k.to_string())
                .collect();
            tile.origin = Origin::Reworded { ignored };
            tile
        }
    }
}

/// A user file that can only have been meant to reword a shipped tile, but
/// no shipped file carries its name: it sets no Exec and no X-TF-Action
/// (or X-DBRRG-Action).
/// 80-logout.desktop was shipped until Restart and Power off replaced it, and
/// a machine whose user had renamed Log out kept that file in its home; the
/// menu then drew it as a grey tile saying "has no Exec".
fn rewords_nothing(shipped: &[SourceFile], user: &SourceFile) -> bool {
    let Ok(entry) = &user.entry else {
        return false;
    };
    entry.get("Exec").is_none() && tf_key(entry, "Action").is_none() && !shipped.iter().any(|f| f.name == user.name)
}

/// Banner lines for the user files `merge` leaves out as rewords of a tile
/// that is no longer shipped.
pub fn leftover_rewords(shipped: &[SourceFile], user: &[SourceFile]) -> Vec<String> {
    user.iter()
        .filter(|u| rewords_nothing(shipped, u))
        .map(|u| {
            format!(
                "~/.config/thinfloe/menu/{} rewords a tile that is no longer shipped and runs nothing, so it is not shown.",
                u.name
            )
        })
        .collect()
}

/// Merge the two directories. Both are sorted together by file name; a user
/// file whose name equals a shipped one (case sensitive) rewords it. A user
/// file that rewords no shipped tile and runs nothing is left out, see
/// `leftover_rewords`.
pub fn merge(shipped: &[SourceFile], user: &[SourceFile]) -> Vec<Tile> {
    let mut tiles: Vec<Tile> = shipped
        .iter()
        .map(|f| match &f.entry {
            Ok(e) => tile_from(&f.name, e, Origin::Shipped),
            Err(e) => Tile::broken(&f.name, Origin::Shipped, format!("{}: {e}", f.name)),
        })
        .collect();
    for u in user {
        if let Some(pos) = tiles
            .iter()
            .position(|t| t.origin == Origin::Shipped && t.file == u.name)
        {
            let shipped = tiles[pos].clone();
            tiles[pos] = reword(shipped, u);
            continue;
        }
        if rewords_nothing(shipped, u) {
            continue;
        }
        tiles.push(match &u.entry {
            Ok(e) => tile_from(&u.name, e, Origin::User),
            Err(e) => Tile::broken(&u.name, Origin::User, format!("{}: {e}", u.name)),
        });
    }
    tiles.sort_by(|a, b| {
        a.file
            .cmp(&b.file)
            .then_with(|| (a.origin == Origin::User).cmp(&(b.origin == Origin::User)))
    });
    tiles
}

/// How many tiles that come from shipped files can be used.
fn usable_shipped(tiles: &[Tile]) -> usize {
    tiles.iter().filter(|t| t.origin != Origin::User && t.usable()).count()
}

/// The tiles the grid shows, and a banner when something was left out.
#[derive(Debug)]
pub struct Grid {
    pub tiles: Vec<Tile>,
    pub banner: Vec<String>,
}

/// The fallback rule: if the user's files leave fewer usable shipped tiles
/// than the shipped set alone has, show the shipped set alone and say why.
pub fn choose(shipped_only: Vec<Tile>, merged: Vec<Tile>, mut banner: Vec<String>) -> Grid {
    if usable_shipped(&merged) < usable_shipped(&shipped_only) {
        banner.push("Your own tiles were left out because they disabled a shipped tile.".to_string());
        return Grid {
            tiles: shipped_only,
            banner,
        };
    }
    Grid { tiles: merged, banner }
}

/// Read both directories and build the grid. A panic while handling the
/// user's files falls back to the shipped set: a restored home is restored
/// again on every boot, so it must not be able to stop the grid appearing.
pub fn load(shipped_dir: &Path, user_dir: &Path) -> Grid {
    let shipped = read_dir_bounded(shipped_dir, MAX_SHIPPED_FILES, "the shipped tile directory");
    let shipped_only = merge(&shipped.files, &[]);
    let mut banner = shipped.notes.clone();
    let user = std::panic::catch_unwind(|| {
        let user = read_dir_bounded(user_dir, MAX_USER_FILES, "~/.config/thinfloe/menu");
        let merged = merge(&shipped.files, &user.files);
        let leftover = leftover_rewords(&shipped.files, &user.files);
        (merged, user.notes, leftover)
    });
    match user {
        Ok((merged, notes, leftover)) => {
            banner.extend(notes);
            banner.extend(leftover);
            choose(shipped_only, merged, banner)
        }
        Err(_) => {
            banner.push("Your own tiles could not be read; only the shipped tiles are shown.".to_string());
            Grid {
                tiles: shipped_only,
                banner,
            }
        }
    }
}

/// Find `program` the way a shell would: as given when it contains a slash,
/// else in each directory of `path`. Only executable regular files count.
pub fn find_program(program: &str, path: &OsStr) -> Option<PathBuf> {
    let executable = |p: &Path| fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0);
    if program.contains('/') {
        let p = PathBuf::from(program);
        return executable(&p).then_some(p);
    }
    std::env::split_paths(path)
        .map(|d| d.join(program))
        .find(|p| executable(p))
}

/// Disable run tiles whose program is not installed. A terminal tile also
/// needs `foot`.
pub fn mark_missing_programs(tiles: &mut [Tile], path: &OsStr) {
    for t in tiles.iter_mut().filter(|t| t.usable() && t.action == Action::Run) {
        let mut needed: Vec<&str> = Vec::new();
        if t.terminal {
            needed.push("foot");
        }
        needed.push(&t.argv[0]);
        if let Some(missing) = needed.into_iter().find(|p| find_program(p, path).is_none()) {
            t.problem = Some(format!("{missing} is not installed"));
        }
    }
}

/// The argv a run tile is started with: `Terminal=true` wraps it in foot.
pub fn command_line(tile: &Tile) -> Vec<String> {
    let mut argv = Vec::new();
    if tile.terminal {
        argv.push("foot".to_string());
        argv.push("--".to_string());
    }
    argv.extend(tile.argv.iter().cloned());
    argv
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdir::TestDir;
    use std::os::unix::fs::symlink;

    fn tmpdir(tag: &str) -> TestDir {
        TestDir::new("tiles", tag)
    }

    fn src(name: &str, text: &str) -> SourceFile {
        SourceFile {
            name: name.to_string(),
            entry: desktop::parse(text),
        }
    }

    fn thinlinc() -> SourceFile {
        src(
            "10-thinlinc.desktop",
            "[Desktop Entry]\nName=ThinLinc\nIcon=/opt/thinlinc/lib/tlclient/thinlinc_128.png\n\
             Exec=/opt/thinlinc/bin/tlclient\nX-TF-Save-On-Exit=true\n",
        )
    }

    #[test]
    fn reword_cannot_set_source_keys() {
        let shipped = src(
            "10-x.desktop",
            "[Desktop Entry]\nName=X\nExec=/opt/x/bin/x\nX-TF-Source-URL=https://e.example/x.deb\n",
        );
        let user = src(
            "10-x.desktop",
            "[Desktop Entry]\nName=Y\nExec=y\nX-TF-Source-URL=http://evil.example/y.deb\n",
        );
        let tiles = merge(&[shipped], &[user]);
        assert!(tiles[0].addon);
        assert_eq!(tiles[0].name, "Y");
        assert_eq!(
            tiles[0].origin,
            Origin::Reworded {
                ignored: vec!["Exec".into(), "X-TF-Source-URL".into()]
            }
        );
        let plain = merge(&[src("30-t.desktop", "[Desktop Entry]\nName=T\nExec=t\n")], &[]);
        assert!(!plain[0].addon);
    }

    #[test]
    fn user_file_may_carry_source_keys() {
        let user = src(
            "90-mine.desktop",
            "[Desktop Entry]\nName=Mine\nExec=/opt/mine/bin/mine\n\
             X-TF-Source-Page=https://e.example/dl\nX-TF-Source-Pattern=mine-(?P<version>[0-9.]+)[.]deb\n",
        );
        let tiles = merge(&[], &[user]);
        assert_eq!(tiles[0].origin, Origin::User);
        assert!(tiles[0].addon);
        assert!(tiles[0].usable());
    }

    fn save_home() -> SourceFile {
        src(
            "40-save-home.desktop",
            "[Desktop Entry]\nName=Back up home\nIcon=hard-drive-download\nX-TF-Action=save-home\n",
        )
    }

    #[test]
    fn sorts_both_directories_together_by_file_name() {
        let tiles = merge(
            &[thinlinc(), save_home()],
            &[src(
                "25-browser.desktop",
                "[Desktop Entry]\nName=Browser\nExec=firefox\n",
            )],
        );
        let files: Vec<&str> = tiles.iter().map(|t| t.file.as_str()).collect();
        assert_eq!(
            files,
            ["10-thinlinc.desktop", "25-browser.desktop", "40-save-home.desktop"]
        );
        assert_eq!(tiles[1].origin, Origin::User);
    }

    #[test]
    fn user_file_rewords_name_comment_icon_only() {
        let tiles = merge(
            &[thinlinc()],
            &[src(
                "10-thinlinc.desktop",
                "[Desktop Entry]\nName=Firmen-Desktop\nComment=Anmelden\nIcon=foot\n\
                 Exec=/bin/false\nTerminal=true\nX-TF-Action=logout\nX-TF-Save-On-Exit=false\nX-TF-Multiple=false\n",
            )],
        );
        assert_eq!(tiles.len(), 1);
        let t = &tiles[0];
        assert_eq!(t.name, "Firmen-Desktop");
        assert_eq!(t.comment.as_deref(), Some("Anmelden"));
        assert_eq!(t.icon.as_deref(), Some("foot"));
        assert_eq!(t.argv, ["/opt/thinlinc/bin/tlclient"]);
        assert!(!t.terminal);
        assert_eq!(t.action, Action::Run);
        assert!(t.save_on_exit);
        assert!(!t.multiple);
        assert_eq!(
            t.origin,
            Origin::Reworded {
                ignored: vec![
                    "Exec".into(),
                    "Terminal".into(),
                    "X-TF-Action".into(),
                    "X-TF-Save-On-Exit".into(),
                    "X-TF-Multiple".into()
                ]
            }
        );
        assert!(t.usable());
    }

    // The test the spec calls easy to leave out and the whole point of the
    // rule: a reword with a broken Exec still launches the shipped tlclient.
    #[test]
    fn reword_with_broken_exec_still_launches_shipped_tlclient() {
        let tiles = merge(
            &[thinlinc()],
            &[src(
                "10-thinlinc.desktop",
                "[Desktop Entry]\nName=TL\nExec=\"unterminated\n",
            )],
        );
        assert_eq!(tiles[0].argv, ["/opt/thinlinc/bin/tlclient"]);
        assert!(tiles[0].usable());
        assert_eq!(command_line(&tiles[0]), ["/opt/thinlinc/bin/tlclient"]);
    }

    #[test]
    fn unreadable_reword_keeps_shipped_text_and_says_so() {
        let tiles = merge(&[thinlinc()], &[src("10-thinlinc.desktop", "garbage\n")]);
        assert_eq!(tiles[0].name, "ThinLinc");
        assert!(tiles[0].usable());
        assert!(tiles[0].note.as_deref().unwrap().contains("could not be read"));
    }

    #[test]
    fn name_match_is_case_sensitive() {
        let tiles = merge(
            &[thinlinc()],
            &[src(
                "10-ThinLinc.desktop",
                "[Desktop Entry]\nName=Mine\nExec=tlclient\n",
            )],
        );
        assert_eq!(tiles.len(), 2);
        assert_eq!(tiles[0].origin, Origin::User, "uppercase T sorts first");
        assert_eq!(tiles[1].name, "ThinLinc");
    }

    #[test]
    fn user_tile_may_only_run() {
        let tiles = merge(
            &[],
            &[
                src("60-x.desktop", "[Desktop Entry]\nName=X\nX-TF-Action=logout\n"),
                src("61-y.desktop", "[Desktop Entry]\nName=Y\nX-TF-Action=reboot\nExec=y\n"),
                src("62-z.desktop", "[Desktop Entry]\nName=Z\nX-TF-Action=run\nExec=z\n"),
            ],
        );
        assert!(
            tiles[0]
                .problem
                .as_deref()
                .unwrap()
                .contains("may only use the run action")
        );
        assert!(tiles[1].problem.is_some());
        assert!(tiles[2].usable());
    }

    #[test]
    fn settings_tile_parses() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../overlay/etc/thinfloe/menu");
        let text = std::fs::read_to_string(dir.join("60-settings.desktop")).unwrap();
        let t = merge(&[src("60-settings.desktop", &text)], &[]).remove(0);
        assert_eq!(t.action, Action::Settings);
        assert_eq!(t.name, "Settings");
        assert_eq!(t.icon.as_deref(), Some("settings"));
        assert!(t.usable() && !t.addon && !t.multiple && !t.save_on_exit);
        assert_eq!(Action::Settings.exit_code(), None);
        assert!(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("icons/settings.svg")
                .is_file(),
            "the Lucide icon is shipped"
        );
    }

    #[test]
    fn user_file_cannot_use_settings_action() {
        let tiles = merge(
            &[],
            &[src(
                "61-mine.desktop",
                "[Desktop Entry]\nName=Mine\nX-TF-Action=settings\n",
            )],
        );
        assert_eq!(
            tiles[0].problem.as_deref(),
            Some("61-mine.desktop: a tile of your own may only use the run action, not 'settings'")
        );
        // A reword of the shipped tile keeps the action.
        let shipped = src(
            "60-settings.desktop",
            "[Desktop Entry]\nName=Settings\nIcon=settings\nX-TF-Action=settings\n",
        );
        let tiles = merge(
            &[shipped],
            &[src(
                "60-settings.desktop",
                "[Desktop Entry]\nName=Einstellungen\nExec=x\n",
            )],
        );
        assert_eq!(tiles[0].action, Action::Settings);
        assert_eq!(tiles[0].name, "Einstellungen");
    }

    #[test]
    fn eject_tile_parses_and_only_a_shipped_file_may_use_it() {
        assert_eq!(Action::parse(Some("eject")), Ok(Action::Eject));
        assert_eq!(Action::Eject.exit_code(), None);
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../overlay/etc/thinfloe/menu");
        let text = std::fs::read_to_string(dir.join("70-eject.desktop")).unwrap();
        let t = merge(&[src("70-eject.desktop", &text)], &[]).remove(0);
        assert_eq!(
            (t.action, t.name.as_str(), t.icon.as_deref()),
            (Action::Eject, "Eject", Some("eject"))
        );
        let svg = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("icons/eject.svg");
        assert!(svg.is_file(), "{} ships", svg.display());
        assert!(t.usable() && !t.addon && !t.multiple && !t.save_on_exit);
        let tiles = merge(
            &[],
            &[src(
                "71-mine.desktop",
                "[Desktop Entry]\nName=Mine\nX-TF-Action=eject\n",
            )],
        );
        assert_eq!(
            tiles[0].problem.as_deref(),
            Some("71-mine.desktop: a tile of your own may only use the run action, not 'eject'")
        );
    }

    #[test]
    fn addon_source_text() {
        let tiles = merge(
            &[
                src(
                    "10-a.desktop",
                    "[Desktop Entry]\nName=A\nExec=a\nX-TF-Source-Apt=https://r.example/deb stable main\n\
                     X-TF-Source-Package=a-pkg\n",
                ),
                src(
                    "11-b.desktop",
                    "[Desktop Entry]\nName=B\nExec=b\nX-TF-Source-Page=https://e.example/dl\n\
                     X-TF-Source-Pattern=b.deb\n",
                ),
                src(
                    "12-c.desktop",
                    "[Desktop Entry]\nName=C\nExec=c\nX-TF-Source-URL=http://e.example/c.tar\n",
                ),
                src("13-d.desktop", "[Desktop Entry]\nName=D\nExec=d\n"),
            ],
            &[],
        );
        assert_eq!(
            tiles[0].source.as_deref(),
            Some("apt · https://r.example/deb stable · a-pkg")
        );
        assert_eq!(tiles[1].source.as_deref(), Some("https://e.example/dl"));
        assert_eq!(tiles[2].source.as_deref(), Some("http://e.example/c.tar"));
        assert_eq!(tiles[3].source, None);
    }

    #[test]
    fn multiple_only_on_run_tiles() {
        let tiles = merge(
            &[
                src("10-a.desktop", "[Desktop Entry]\nName=A\nExec=a\nX-TF-Multiple=true\n"),
                src("20-b.desktop", "[Desktop Entry]\nName=B\nExec=b\n"),
                src(
                    "40-save-home.desktop",
                    "[Desktop Entry]\nName=S\nX-TF-Action=save-home\nX-TF-Multiple=true\n",
                ),
            ],
            &[src(
                "70-u.desktop",
                "[Desktop Entry]\nName=U\nExec=u\nX-TF-Multiple=true\n",
            )],
        );
        assert!(tiles[0].multiple);
        assert!(!tiles[1].multiple, "default is one at a time");
        assert!(!tiles[2].multiple, "not on save-home");
        assert!(tiles[3].multiple, "a user's own run tile may set it");
    }

    #[test]
    fn the_shipped_program_tiles_allow_several_copies() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../overlay/etc/thinfloe/menu");
        let read = |f: &str| {
            let text = std::fs::read_to_string(dir.join(f)).unwrap();
            merge(&[src(f, &text)], &[]).remove(0)
        };
        for f in ["10-thinlinc.desktop", "20-oxulnk.desktop", "30-terminal.desktop"] {
            assert!(read(f).multiple, "{f}");
        }
        for f in [
            "40-save-home.desktop",
            "50-upgrade-image.desktop",
            "60-settings.desktop",
            "80-reboot.desktop",
            "81-poweroff.desktop",
        ] {
            assert!(!read(f).multiple, "{f}");
        }
    }

    #[test]
    fn save_on_exit_ignored_outside_run() {
        let tiles = merge(
            &[src(
                "40-save-home.desktop",
                "[Desktop Entry]\nName=B\nX-TF-Action=save-home\nX-TF-Save-On-Exit=true\nTerminal=true\n",
            )],
            &[src(
                "70-u.desktop",
                "[Desktop Entry]\nName=U\nExec=u\nX-TF-Save-On-Exit=true\n",
            )],
        );
        assert!(!tiles[0].save_on_exit);
        assert!(!tiles[0].terminal);
        assert!(tiles[1].save_on_exit, "valid on a user run tile");
    }

    #[test]
    fn the_ending_actions_and_their_exit_codes() {
        assert_eq!(Action::parse(Some("reboot")), Ok(Action::Reboot));
        assert_eq!(Action::parse(Some("poweroff")), Ok(Action::Poweroff));
        assert_eq!(Action::Logout.exit_code(), Some(0));
        assert_eq!(Action::Reboot.exit_code(), Some(10));
        assert_eq!(Action::Poweroff.exit_code(), Some(11));
        assert_eq!(Action::Run.exit_code(), None);
        assert_eq!(Action::SaveHome.exit_code(), None);
    }

    #[test]
    fn one_malformed_file_disables_one_tile() {
        let tiles = merge(
            &[thinlinc()],
            &[
                src("60-bad.desktop", "[Desktop Entry]\nName=Bad\nnot a line\n"),
                src("61-good.desktop", "[Desktop Entry]\nName=Good\nExec=good\n"),
            ],
        );
        assert_eq!(tiles.len(), 3);
        assert!(tiles[0].usable());
        assert_eq!(
            tiles[1].problem.as_deref(),
            Some("60-bad.desktop: line 3 is not a desktop entry line")
        );
        assert!(tiles[2].usable());
    }

    fn reboot() -> SourceFile {
        src(
            "80-reboot.desktop",
            "[Desktop Entry]\nName=Restart\nIcon=rotate-ccw\nX-TF-Action=reboot\n",
        )
    }

    /// What a machine may carry from when 80-logout.desktop was shipped: a
    /// file that only reworded it.
    fn old_logout_reword() -> SourceFile {
        src(
            "80-logout.desktop",
            "[Desktop Entry]\nName=Abmelden\nComment=Sitzung beenden\nIcon=log-out\n",
        )
    }

    #[test]
    fn a_reword_of_a_tile_no_longer_shipped_is_not_drawn() {
        let tiles = merge(&[thinlinc(), reboot()], &[old_logout_reword()]);
        let files: Vec<&str> = tiles.iter().map(|t| t.file.as_str()).collect();
        assert_eq!(files, ["10-thinlinc.desktop", "80-reboot.desktop"]);
        assert!(tiles.iter().all(|t| t.usable()));
    }

    #[test]
    fn a_reword_of_a_tile_no_longer_shipped_is_named_in_the_banner() {
        let shipped = tmpdir("orphan-shipped");
        let user = tmpdir("orphan-user");
        fs::write(
            shipped.join("80-reboot.desktop"),
            "[Desktop Entry]\nName=Restart\nX-TF-Action=reboot\n",
        )
        .unwrap();
        fs::write(
            user.join("80-logout.desktop"),
            "[Desktop Entry]\nName=Abmelden\nIcon=log-out\n",
        )
        .unwrap();
        let grid = load(&shipped, &user);
        assert_eq!(grid.tiles.len(), 1);
        assert_eq!(grid.banner.len(), 1, "{:?}", grid.banner);
        assert!(grid.banner[0].contains("80-logout.desktop"), "{:?}", grid.banner);
    }

    #[test]
    fn a_user_file_without_exec_that_names_an_action_is_still_drawn_broken() {
        // Not a leftover reword: the file asks for something, so the grey
        // tile says why it cannot have it.
        let tiles = merge(
            &[],
            &[src("60-x.desktop", "[Desktop Entry]\nName=X\nX-TF-Action=logout\n")],
        );
        assert_eq!(tiles.len(), 1);
        assert!(tiles[0].problem.is_some());
    }

    #[test]
    fn a_user_run_tile_with_a_broken_exec_is_still_drawn_broken() {
        let tiles = merge(&[], &[src("60-x.desktop", "[Desktop Entry]\nName=X\nExec=\"x\n")]);
        assert_eq!(tiles.len(), 1);
        assert!(tiles[0].problem.is_some());
    }

    #[test]
    fn old_keys_are_read() {
        let tiles = merge(
            &[src(
                "40-save-home.desktop",
                "[Desktop Entry]\nName=B\nX-DBRRG-Action=save-home\n",
            )],
            &[src(
                "70-u.desktop",
                "[Desktop Entry]\nName=U\nExec=u\nX-DBRRG-Multiple=true\n",
            )],
        );
        assert_eq!(tiles[0].action, Action::SaveHome);
        assert!(tiles[1].multiple);
    }

    #[test]
    fn new_key_wins_over_old() {
        let tiles = merge(
            &[],
            &[src(
                "70-u.desktop",
                "[Desktop Entry]\nName=U\nExec=u\nX-TF-Multiple=false\nX-DBRRG-Multiple=true\n",
            )],
        );
        assert!(!tiles[0].multiple);
    }

    #[test]
    fn old_action_key_still_limited_for_user_files() {
        let tiles = merge(
            &[],
            &[src(
                "60-x.desktop",
                "[Desktop Entry]\nName=X\nX-DBRRG-Action=reboot\nExec=y\n",
            )],
        );
        assert_eq!(
            tiles[0].problem.as_deref(),
            Some("60-x.desktop: a tile of your own may only use the run action, not 'reboot'")
        );
    }

    #[test]
    fn reword_names_old_shipped_only_keys() {
        let tiles = merge(
            &[thinlinc()],
            &[src(
                "10-thinlinc.desktop",
                "[Desktop Entry]\nName=TL\nX-DBRRG-Multiple=true\n",
            )],
        );
        match &tiles[0].origin {
            Origin::Reworded { ignored } => assert!(ignored.contains(&"X-DBRRG-Multiple".to_string())),
            o => panic!("{o:?}"),
        }
    }

    #[test]
    fn old_action_key_counts_for_the_runs_nothing_rule() {
        let tiles = merge(
            &[],
            &[src("60-x.desktop", "[Desktop Entry]\nName=X\nX-DBRRG-Action=run\n")],
        );
        assert_eq!(tiles.len(), 1);
        assert!(tiles[0].problem.as_deref().unwrap().contains("has no Exec"));
    }

    #[test]
    fn upgrade_tile_keeps_its_file_name() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../overlay/etc/thinfloe/menu");
        let text = std::fs::read_to_string(dir.join("50-upgrade-image.desktop")).unwrap();
        let shipped = src("50-upgrade-image.desktop", &text);
        let tiles = merge(
            std::slice::from_ref(&shipped),
            &[src("50-upgrade-image.desktop", "[Desktop Entry]\nName=Neu\n")],
        );
        assert_eq!(tiles[0].action, Action::Upgrade);
        assert_eq!(tiles[0].name, "Neu");
        assert!(matches!(tiles[0].origin, Origin::Reworded { .. }));
    }

    #[test]
    fn the_upgrade_tile_is_a_menu_action() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../overlay/etc/thinfloe/menu");
        let text = std::fs::read_to_string(dir.join("50-upgrade-image.desktop")).unwrap();
        let t = merge(&[src("50-upgrade-image.desktop", &text)], &[]).remove(0);
        assert_eq!(t.action, Action::Upgrade);
        assert_eq!(t.name, "FloeStore");
        assert_eq!(t.icon.as_deref(), Some("circle-fading-arrow-up"));
        // The icon ships with the menu (installed to /usr/share/thinfloe/icons).
        let svg = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("icons/circle-fading-arrow-up.svg");
        assert!(svg.is_file(), "{svg:?}");
        assert!(t.argv.is_empty(), "{:?}", t.argv);
        assert!(!t.terminal);
        assert!(t.usable() && !t.addon && !t.multiple && !t.save_on_exit);
        assert_eq!(Action::Upgrade.exit_code(), None);
    }

    #[test]
    fn user_file_cannot_use_upgrade_action() {
        let tiles = merge(
            &[],
            &[src(
                "61-mine.desktop",
                "[Desktop Entry]\nName=Mine\nX-TF-Action=upgrade\n",
            )],
        );
        assert_eq!(
            tiles[0].problem.as_deref(),
            Some("61-mine.desktop: a tile of your own may only use the run action, not 'upgrade'")
        );
    }

    #[test]
    fn falls_back_to_shipped_set_when_merge_loses_a_shipped_tile() {
        let shipped_only = merge(&[thinlinc()], &[]);
        let mut merged = shipped_only.clone();
        merged[0].problem = Some("broken".into());
        let grid = choose(shipped_only, merged, Vec::new());
        assert!(grid.tiles[0].usable());
        assert_eq!(grid.banner.len(), 1);
    }

    #[test]
    fn reads_at_most_32_user_files_in_name_order() {
        let d = tmpdir("cap");
        for i in 0..40 {
            fs::write(
                d.join(format!("{i:02}.desktop")),
                format!("[Desktop Entry]\nName=T{i}\nExec=x\n"),
            )
            .unwrap();
        }
        let got = read_dir_bounded(&d, MAX_USER_FILES, "~/.config/thinfloe/menu");
        assert_eq!(got.files.len(), 32);
        assert_eq!(got.files[0].name, "00.desktop");
        assert_eq!(got.files[31].name, "31.desktop");
        assert!(got.notes[0].contains("only the first 32"));
    }

    #[test]
    fn refuses_symlinked_or_file_directory() {
        let d = tmpdir("dirkind");
        let real = d.join("real");
        fs::create_dir(&real).unwrap();
        fs::write(real.join("a.desktop"), "[Desktop Entry]\nName=A\nExec=a\n").unwrap();
        symlink(&real, d.join("link")).unwrap();
        fs::write(d.join("file"), "x").unwrap();
        let link = read_dir_bounded(&d.join("link"), 32, "L");
        assert!(link.files.is_empty());
        assert_eq!(link.notes, ["L is not a directory, so it was ignored"]);
        assert!(read_dir_bounded(&d.join("file"), 32, "F").files.is_empty());
        let missing = read_dir_bounded(&d.join("nope"), 32, "N");
        assert!(missing.files.is_empty() && missing.notes.is_empty());
    }

    #[test]
    fn refuses_fifo_symlink_and_oversized_files() {
        let d = tmpdir("files");
        symlink("/dev/zero", d.join("a.desktop")).unwrap();
        let st = std::process::Command::new("mkfifo")
            .arg(d.join("b.desktop"))
            .status()
            .unwrap();
        assert!(st.success());
        fs::write(d.join("c.desktop"), vec![b'x'; (MAX_FILE_BYTES + 1) as usize]).unwrap();
        fs::write(d.join("d.desktop"), [0xff, 0xfe]).unwrap();
        let got = read_dir_bounded(&d, 32, "D");
        let errs: Vec<String> = got.files.iter().map(|f| f.entry.clone().unwrap_err()).collect();
        assert_eq!(
            errs,
            [
                "not a regular file",
                "not a regular file",
                "larger than 64 KiB",
                "not UTF-8 text"
            ]
        );
    }

    #[test]
    fn huge_directory_is_bounded() {
        let d = tmpdir("huge");
        for i in 0..(MAX_DIR_ENTRIES + 10) {
            fs::write(d.join(format!("f{i}")), "").unwrap();
        }
        let got = read_dir_bounded(&d, 32, "H");
        assert!(got.files.is_empty());
        assert!(got.notes[0].contains("more than 4096 entries"));
    }

    #[test]
    fn missing_program_disables_tile() {
        let d = tmpdir("path");
        let bin = d.join("bin");
        fs::create_dir(&bin).unwrap();
        fs::write(bin.join("present"), "#!/bin/sh\n").unwrap();
        fs::set_permissions(bin.join("present"), fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(bin.join("noexec"), "").unwrap();
        let mut tiles = merge(
            &[],
            &[
                src("1.desktop", "[Desktop Entry]\nName=P\nExec=present\n"),
                src("2.desktop", "[Desktop Entry]\nName=Q\nExec=absent --x\n"),
                src("3.desktop", "[Desktop Entry]\nName=R\nExec=noexec\n"),
                src("4.desktop", "[Desktop Entry]\nName=S\nExec=present\nTerminal=true\n"),
            ],
        );
        mark_missing_programs(&mut tiles, bin.as_os_str());
        assert!(tiles[0].usable());
        assert_eq!(tiles[1].problem.as_deref(), Some("absent is not installed"));
        assert_eq!(tiles[2].problem.as_deref(), Some("noexec is not installed"));
        assert_eq!(tiles[3].problem.as_deref(), Some("foot is not installed"));
    }

    #[test]
    fn overlong_text_is_cut() {
        let long = "x".repeat(60_000);
        let tiles = merge(
            &[],
            &[src(
                "1.desktop",
                &format!("[Desktop Entry]\nName={long}\nComment={long}\nExec=x\n"),
            )],
        );
        assert_eq!(tiles[0].name.chars().count(), MAX_TEXT_CHARS);
        assert_eq!(tiles[0].comment.as_ref().unwrap().chars().count(), MAX_TEXT_CHARS);
    }

    #[test]
    fn a_long_icon_path_is_kept_whole() {
        // A path in a deep directory (a long TMPDIR, a home on a network
        // share) is longer than the text limit. Cut there, it named no file
        // and the tile drew its letter instead of the icon.
        let path = format!("/{}/icon.svg", "d".repeat(200));
        let tile = format!("[Desktop Entry]\nName=N\nExec=x\nIcon={path}\n");
        let tiles = merge(&[], &[src("1.desktop", &tile)]);
        assert_eq!(tiles[0].icon.as_deref(), Some(path.as_str()));
        let reworded = merge(
            &[src("30-t.desktop", "[Desktop Entry]\nName=T\nExec=t\n")],
            &[src("30-t.desktop", &format!("[Desktop Entry]\nIcon={path}\n"))],
        );
        assert_eq!(reworded[0].icon.as_deref(), Some(path.as_str()));
    }

    #[test]
    fn an_icon_longer_than_a_path_can_be_is_no_icon() {
        let huge = format!("/{}", "d".repeat(MAX_ICON_BYTES));
        let tiles = merge(
            &[],
            &[src(
                "1.desktop",
                &format!("[Desktop Entry]\nName=N\nExec=x\nIcon={huge}\n"),
            )],
        );
        assert_eq!(tiles[0].icon, None);
        assert!(tiles[0].usable(), "the tile itself stays usable");
    }

    #[test]
    fn text_is_one_line() {
        let tiles = merge(
            &[],
            &[
                src(
                    "1.desktop",
                    "[Desktop Entry]\nName=a\\nb\tc\nComment=\\n\\n\\nlow\nExec=x\n",
                ),
                src("2.desktop", "[Desktop Entry]\nName=\\n\\n\\n\nExec=x\n"),
            ],
        );
        assert_eq!(tiles[0].name, "a b c");
        assert_eq!(tiles[0].comment.as_deref(), Some("low"));
        assert_eq!(tiles[1].problem.as_deref(), Some("2.desktop has no Name"));
    }

    #[test]
    fn terminal_tile_runs_in_foot() {
        let tiles = merge(
            &[src(
                "50-u.desktop",
                "[Desktop Entry]\nName=U\nExec=sudo thinfloe-upgrade\nTerminal=true\n",
            )],
            &[],
        );
        assert_eq!(command_line(&tiles[0]), ["foot", "--", "sudo", "thinfloe-upgrade"]);
    }
}
