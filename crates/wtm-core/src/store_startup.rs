//! Store apps that start at sign-in. An app declares its startup tasks in its
//! package's manifest:
//!
//! ```xml
//! <Application Id="App" Executable="App\app.exe">
//!   <Extensions>
//!     <uap5:Extension Category="windows.startupTask" Executable="App\tray.exe">
//!       <uap5:StartupTask TaskId="Tray" Enabled="false" DisplayName="Example" />
//!     </uap5:Extension>
//!   </Extensions>
//! </Application>
//! ```
//!
//! Windows keeps whether each is on in the user's registry, under
//! `AppModel\SystemAppData\<package family>\<task id>`, value `State`, with
//! the numbers of the documented `StartupTaskState`. That place is not
//! documented itself, so it is only read here, never written.

use std::collections::HashMap;
use std::path::Path;

use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, KEY_READ};

use crate::startup::{StartupEntry, StartupScope, StartupSource};
use crate::startup_impact::unescape;

const STATES: &str = r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\SystemAppData";
/// Largest manifest read.
const MAX_MANIFEST_BYTES: u64 = 4 * 1024 * 1024;

/// The startup tasks of the current user's Store apps.
pub(crate) fn entries() -> Vec<StartupEntry> {
    let Ok(apps) = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(STATES, KEY_READ)
    else {
        return Vec::new();
    };
    distinct(
        states(&apps)
            .iter()
            .filter_map(|(family, task, state)| {
                let package = family.rsplit_once('_')?.0.to_owned();
                Some((package, task.clone(), entry(family, task, *state)?))
            })
            .collect(),
    )
}

/// The entries (each with its package and task id) under a name of their own:
/// lists tell them apart by it. Two apps may share one, and an app may have
/// several tasks without a name.
fn distinct(found: Vec<(String, String, StartupEntry)>) -> Vec<StartupEntry> {
    let mut names = HashMap::new();
    let mut in_package = HashMap::new();
    for (package, _, e) in &found {
        let name = e.name.to_lowercase();
        *in_package
            .entry((name.clone(), package.clone()))
            .or_insert(0) += 1;
        *names.entry(name).or_insert(0) += 1;
    }
    found
        .into_iter()
        .map(|(package, task, mut e)| {
            let name = e.name.to_lowercase();
            if names[&name] > 1 {
                e.name = if in_package[&(name, package.clone())] > 1 {
                    format!("{} ({package}, {task})", e.name)
                } else {
                    format!("{} ({package})", e.name)
                };
            }
            e
        })
        .collect()
}

/// Every package family and subkey under `apps` with a `State`. Apps keep
/// other things there too; only the manifest tells which are startup tasks.
fn states(apps: &RegKey) -> Vec<(String, String, u32)> {
    let mut out = Vec::new();
    for family in apps.enum_keys().filter_map(Result::ok) {
        let Ok(app) = apps.open_subkey_with_flags(&family, KEY_READ) else {
            continue;
        };
        for task in app.enum_keys().filter_map(Result::ok) {
            if let Ok(state) = app
                .open_subkey_with_flags(&task, KEY_READ)
                .and_then(|k| k.get_value::<u32, _>("State"))
            {
                out.push((family.clone(), task, state));
            }
        }
    }
    out
}

/// `StartupTaskState`: turned on by the user (2) or by a policy (4). The
/// others are off: never turned on (0), turned off by the user (1) or by a
/// policy (3).
fn is_on(state: u32) -> bool {
    matches!(state, 2 | 4)
}

/// The entry of a task, unless the installed version of its app no longer
/// declares it: Windows keeps the state of tasks an update removed.
fn entry(family: &str, task: &str, state: u32) -> Option<StartupEntry> {
    let (package, _) = family.rsplit_once('_')?;
    wtm_sys::packages::installed(family)
        .iter()
        .find_map(|full| {
            let manifest = read_manifest(&wtm_sys::packages::folder(full)?)?;
            let declared = parse(&manifest, task)?;
            let text = |raw: &str| {
                shown_text(raw, package, |reference| {
                    wtm_sys::packages::resource_text(full, reference)
                })
            };
            Some(StartupEntry {
                name: text(&declared.name)
                    .or_else(|| text(&declared.app))
                    .unwrap_or_else(|| package.to_owned()),
                command: match &declared.program {
                    Some(program) => wtm_sys::packages::program_folder(full)?
                        .join(program)
                        .display()
                        .to_string(),
                    None => String::new(),
                },
                scope: StartupScope::CurrentUser,
                source: StartupSource::StoreApp,
                enabled: is_on(state),
                publisher: text(&declared.publisher),
                app_id: declared.application.map(|id| format!("{family}!{id}")),
            })
        })
}

/// The manifest in a package's folder. Apps can be moved to other drives, and
/// a slow or missing one must not hold up the list.
fn read_manifest(folder: &Path) -> Option<String> {
    let path = folder.join("AppxManifest.xml");
    if !wtm_sys::volumes::stays_on_fixed_drives(path.to_str()?)
        || std::fs::metadata(&path).ok()?.len() > MAX_MANIFEST_BYTES
    {
        return None;
    }
    std::fs::read_to_string(&path).ok()
}

/// What a manifest says about one startup task and its app.
#[derive(Debug, Default, PartialEq, Eq)]
struct Declared {
    name: String,
    /// Relative to the package's program folder; apps made of web pages have none.
    program: Option<String>,
    /// The id of the application the task belongs to.
    application: Option<String>,
    app: String,
    publisher: String,
}

/// The startup task `task` in `manifest`, `None` if it is not declared there.
/// Windows ignores the letter case of task ids.
fn parse(manifest: &str, task: &str) -> Option<Declared> {
    let (mut app, mut publisher) = (None, None);
    let mut application = None;
    // The program of the enclosing application and extension.
    let (mut app_program, mut extension_program) = (None, None);
    let mut rest = manifest;
    while let Some((tag, after)) = next_tag(rest) {
        rest = after;
        let content = || unescape(after.split('<').next().unwrap_or("").trim());
        match tag_name(tag) {
            // The package's own properties come before any application.
            "DisplayName" => _ = app.get_or_insert_with(content),
            "PublisherDisplayName" => _ = publisher.get_or_insert_with(content),
            "Application" => {
                application = attribute(tag, "Id");
                app_program = attribute(tag, "Executable");
                extension_program = None;
            }
            "Extension" => extension_program = attribute(tag, "Executable"),
            "StartupTask"
                if attribute(tag, "TaskId").is_some_and(|id| id.eq_ignore_ascii_case(task)) =>
            {
                return Some(Declared {
                    name: attribute(tag, "DisplayName").unwrap_or_default(),
                    program: extension_program
                        .or(app_program)
                        .map(|p| p.replace('/', r"\")),
                    application,
                    app: app.unwrap_or_default(),
                    publisher: publisher.unwrap_or_default(),
                });
            }
            _ => {}
        }
    }
    None
}

/// The name of a start tag. Prefixes such as `uap5:` only say which schema
/// version came first.
fn tag_name(tag: &str) -> &str {
    let name = tag.split([' ', '\t', '\r', '\n', '/']).next().unwrap_or("");
    name.rsplit(':').next().unwrap_or(name)
}

/// The ids of the applications in the package installed to `folder`.
pub(crate) fn applications(folder: &Path) -> Vec<String> {
    read_manifest(folder).map_or_else(Vec::new, |manifest| application_ids(&manifest))
}

fn application_ids(manifest: &str) -> Vec<String> {
    let mut ids = Vec::new();
    let mut rest = manifest;
    while let Some((tag, after)) = next_tag(rest) {
        rest = after;
        if tag_name(tag) == "Application" {
            ids.extend(attribute(tag, "Id"));
        }
    }
    ids
}

/// The next start tag in `xml` without its brackets, and the text after it.
/// End tags, comments, declarations and CDATA are passed over.
fn next_tag(xml: &str) -> Option<(&str, &str)> {
    let mut rest = xml;
    loop {
        rest = &rest[rest.find('<')? + 1..];
        let skip_to = if rest.starts_with("!--") {
            "-->"
        } else if rest.starts_with("![CDATA[") {
            "]]>"
        } else if rest.starts_with(['!', '?', '/']) {
            ">"
        } else {
            break;
        };
        rest = &rest[rest.find(skip_to)? + skip_to.len()..];
    }
    // A quoted value may hold a bracket.
    let mut quote = None;
    let end = rest.find(|c| match quote {
        Some(q) => {
            if c == q {
                quote = None;
            }
            false
        }
        None if c == '"' || c == '\'' => {
            quote = Some(c);
            false
        }
        None => c == '>',
    })?;
    Some((&rest[..end], &rest[end + 1..]))
}

/// The value of attribute `name` in a start tag, in either kind of quotes.
fn attribute(tag: &str, name: &str) -> Option<String> {
    let mut rest = tag;
    loop {
        let (before, after) = rest.split_once('=')?;
        let after = after.trim_start();
        let quote = after.chars().next().filter(|c| matches!(c, '"' | '\''))?;
        let (value, next) = after[1..].split_once(quote)?;
        if before.split_whitespace().next_back() == Some(name) {
            return Some(unescape(value));
        }
        rest = next;
    }
}

/// A manifest text as shown to the user: as written, or looked up through
/// `find` when it is only the name of a text in the app's resources. `None`
/// when there is nothing to show.
fn shown_text(raw: &str, package: &str, find: impl Fn(&str) -> Option<String>) -> Option<String> {
    const PREFIX: &str = "ms-resource:";
    let raw = raw.trim();
    let Some(key) = raw
        .get(..PREFIX.len())
        .filter(|p| p.eq_ignore_ascii_case(PREFIX))
        .map(|_| &raw[PREFIX.len()..])
    else {
        return (!raw.is_empty()).then(|| raw.to_owned());
    };
    // Already a full address.
    if key.starts_with("//") {
        return find(raw);
    }
    // A bare name is a text in "resources"; a path may name another map.
    let key = key.trim_start_matches('/');
    find(&format!("{PREFIX}//{package}/resources/{key}"))
        .or_else(|| find(&format!("{PREFIX}//{package}/{key}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MANIFEST: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<!-- <StartupTask TaskId="Commented" DisplayName="No" /> -->
<Package xmlns:uap5="http://example/5" xmlns:desktop="http://example/d">
  <Identity Name="Example.Suite" Publisher="CN=Example" Version="1.0.0.0" />
  <Properties>
    <DisplayName>Example &amp; Sons</DisplayName>
    <PublisherDisplayName>Example Software Ltd.</PublisherDisplayName>
  </Properties>
  <Applications>
    <Application Id="One" Executable="One/one.exe" EntryPoint="a > b">
      <uap:VisualElements DisplayName="Not this one" />
      <Extensions>
        <uap3:Extension Category="windows.fileTypeAssociation" Executable="other.exe">
          <uap3:DisplayName>Files</uap3:DisplayName>
        </uap3:Extension>
        <uap5:Extension Category="windows.startupTask">
          <uap5:StartupTask
              TaskId="OneTask" Enabled="false"
              DisplayName="ms-resource:TaskName" />
        </uap5:Extension>
        <desktop:Extension Category="windows.startupTask" Executable='tray\tray.exe'>
          <desktop:StartupTask DisplayName='One "tray"' TaskId='TrayTask'></desktop:StartupTask>
        </desktop:Extension>
      </Extensions>
    </Application>
    <Application Id="Two" StartPage="index.html">
      <Extensions>
        <uap5:Extension Category="windows.startupTask">
          <uap5:StartupTask TaskId="Web" />
        </uap5:Extension>
      </Extensions>
    </Application>
  </Applications>
</Package>"#;

    #[test]
    fn a_task_runs_its_extensions_program_or_else_the_applications() {
        let one = parse(MANIFEST, "OneTask").unwrap();
        assert_eq!(one.name, "ms-resource:TaskName");
        assert_eq!(one.program.as_deref(), Some(r"One\one.exe"));
        assert_eq!(one.application.as_deref(), Some("One"));
        assert_eq!(one.app, "Example & Sons");
        assert_eq!(one.publisher, "Example Software Ltd.");

        let tray = parse(MANIFEST, "TrayTask").unwrap();
        assert_eq!(tray.name, r#"One "tray""#);
        assert_eq!(tray.program.as_deref(), Some(r"tray\tray.exe"));

        // The program of the application before it is not taken over.
        let web = parse(MANIFEST, "Web").unwrap();
        assert_eq!((web.name.as_str(), web.program), ("", None));
        assert_eq!(web.application.as_deref(), Some("Two"));
    }

    #[test]
    fn a_package_names_its_applications() {
        assert_eq!(application_ids(MANIFEST), ["One", "Two"]);
        assert!(application_ids("<Package><Applications/></Package>").is_empty());
        assert!(applications(Path::new(r"C:\no\such\package")).is_empty());
    }

    #[test]
    fn only_declared_tasks_are_found() {
        // Windows compares task ids without regard to case.
        assert!(parse(MANIFEST, "ONETASK").is_some());
        assert_eq!(parse(MANIFEST, "Removed"), None);
        assert_eq!(parse(MANIFEST, "Commented"), None);
        for broken in [
            "",
            "<",
            "<StartupTask TaskId=\"a",
            "<StartupTask TaskId>",
            "<!-- ",
        ] {
            assert_eq!(parse(broken, "a"), None, "{broken}");
        }
    }

    #[test]
    fn attributes_match_whole_names() {
        let tag = r#"StartupTask OtherTaskId="x" TaskId = 'It is "a"' DisplayName="a=b &lt;c&gt;""#;
        assert_eq!(attribute(tag, "TaskId").as_deref(), Some(r#"It is "a""#));
        assert_eq!(attribute(tag, "DisplayName").as_deref(), Some("a=b <c>"));
        assert_eq!(attribute(tag, "Executable"), None);
    }

    #[test]
    fn texts_are_shown_as_written_or_looked_up() {
        let none = |_: &str| None;
        assert_eq!(
            shown_text(" Example ", "P", none).as_deref(),
            Some("Example")
        );
        assert_eq!(shown_text("  ", "P", none), None);
        // A name whose text is missing is never shown itself.
        assert_eq!(shown_text("ms-resource:Name", "P", none), None);

        let known = |wanted: &'static str| {
            move |asked: &str| (asked == wanted).then(|| "Example".to_owned())
        };
        for (raw, asked) in [
            ("ms-resource:Name", "ms-resource://P/resources/Name"),
            ("MS-Resource:/Name", "ms-resource://P/resources/Name"),
            ("ms-resource:App/Name", "ms-resource://P/App/Name"),
            ("ms-resource://Q/App/Name", "ms-resource://Q/App/Name"),
        ] {
            let text = shown_text(raw, "P", known(asked));
            assert_eq!(text.as_deref(), Some("Example"), "{raw}");
        }
        assert_eq!(shown_text("é", "P", none).as_deref(), Some("é"));
    }

    #[test]
    fn tasks_with_the_same_name_can_be_told_apart() {
        let found = [
            ("A", "One", "Suite"),
            ("A", "Two", "suite"),
            ("B", "X", "Other"),
            ("C", "X", "Chat"),
            ("D", "X", "Chat"),
        ]
        .map(|(package, task, name)| {
            let entry = StartupEntry {
                name: name.into(),
                command: String::new(),
                scope: StartupScope::CurrentUser,
                source: StartupSource::StoreApp,
                enabled: true,
                publisher: None,
                app_id: None,
            };
            (package.to_owned(), task.to_owned(), entry)
        })
        .to_vec();
        let names: Vec<_> = distinct(found).into_iter().map(|e| e.name).collect();
        assert_eq!(
            names,
            [
                "Suite (A, One)",
                "suite (A, Two)",
                "Other",
                "Chat (C)",
                "Chat (D)"
            ]
        );
    }

    #[test]
    fn on_is_the_users_or_a_policys_choice() {
        let on: Vec<u32> = (0..8).filter(|&s| is_on(s)).collect();
        assert_eq!(on, [2, 4]);
    }

    #[test]
    fn subkeys_without_a_state_are_no_tasks() {
        let base = format!(r"Software\RustWTM-test-store-{}", std::process::id());
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let (apps, _) = hkcu.create_subkey(&base).unwrap();
        for (path, state) in [
            (r"App_1\Task", Some(2u32)),
            (r"App_1\Other", None),
            (r"App_2\Task", Some(1)),
        ] {
            let (key, _) = apps.create_subkey(path).unwrap();
            if let Some(state) = state {
                key.set_value("State", &state).unwrap();
            }
        }
        // A state of another type is not one.
        let (text, _) = apps.create_subkey(r"App_2\Text").unwrap();
        text.set_value("State", &"2").unwrap();

        let mut found = states(&apps);
        hkcu.delete_subkey_all(&base).unwrap();
        found.sort();
        assert_eq!(
            found,
            [
                ("App_1".to_owned(), "Task".to_owned(), 2),
                ("App_2".to_owned(), "Task".to_owned(), 1),
            ]
        );
    }

    #[test]
    fn an_app_that_is_gone_has_no_entry() {
        assert_eq!(entry("RustWTM.Test_0123456789abc", "Task", 2), None);
        assert_eq!(entry("no publisher", "Task", 2), None);
    }
}
