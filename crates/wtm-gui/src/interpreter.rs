//! What an interpreter runs: "python.exe" alone does not say which program it
//! is, its script does.
//!
//! A command line can hold passwords and tokens, so only the name of a script,
//! module or jar is ever returned, never an argument or inline code. Whatever
//! is not surely such a name gives nothing.

/// The longest label, in characters.
const MAX_CHARS: usize = 60;
/// How many folders above a script are searched for its project's name.
const MAX_FOLDERS: usize = 5;

/// File names that say nothing by themselves; their project's folder does.
const GENERIC: &[&str] = &[
    "__main__",
    "app",
    "bootstrap",
    "cli",
    "daemon",
    "entry",
    "index",
    "launcher",
    "main",
    "program",
    "run",
    "script",
    "server",
    "service",
    "start",
    "worker",
    "worker-service",
    "wrapper",
];

/// Folders inside a project, not named after it.
const INNER_FOLDERS: &[&str] = &[
    ".bin",
    "app",
    "archive-v0",
    "bin",
    "build",
    "cache",
    "debug",
    "dist",
    "lib",
    "libexec",
    "node_modules",
    "out",
    "release",
    "resources",
    "scripts",
    "site-packages",
    "src",
    "tools",
    "win-x64",
    "x64",
];

/// Programs of Windows that start or load the file they are given.
const LAUNCHERS: &[&str] = &[
    "cmd", "conhost", "explorer", "mshta", "regsvr32", "rundll32",
];

const JS: &[&str] = &["js", "mjs", "cjs", "jsx", "ts", "mts", "cts", "tsx"];

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Python,
    Node,
    /// Bun and Deno also run a project's named tasks.
    Bun,
    Deno,
    Java,
    DotNet,
    PowerShell,
    ScriptHost,
}

impl Kind {
    fn of(exe: &str) -> Option<Self> {
        Some(match stem(exe).to_lowercase().as_str() {
            "py" | "pyw" => Self::Python,
            "node" => Self::Node,
            "bun" => Self::Bun,
            "deno" => Self::Deno,
            "java" | "javaw" => Self::Java,
            "dotnet" => Self::DotNet,
            "powershell" | "pwsh" => Self::PowerShell,
            "wscript" | "cscript" => Self::ScriptHost,
            // python, pythonw, python3, python3.12 ...
            name => {
                let version = name.strip_prefix("python")?;
                let version = version.strip_prefix('w').unwrap_or(version);
                let version = version
                    .strip_suffix('t')
                    .filter(|v| !v.is_empty())
                    .unwrap_or(version);
                if !version.is_empty()
                    && !version
                        .split('.')
                        .all(|part| !part.is_empty() && part.bytes().all(|c| c.is_ascii_digit()))
                {
                    return None;
                }
                Self::Python
            }
        })
    }

    /// The extensions of the files it runs.
    fn scripts(self) -> &'static [&'static str] {
        match self {
            // Installed Python programs start through a small .exe.
            Self::Python => &["py", "pyw", "pyc", "pyz", "exe"],
            Self::Node | Self::Bun | Self::Deno => JS,
            Self::Java => &["jar", "java"],
            Self::DotNet => &["dll"],
            Self::PowerShell => &["ps1"],
            Self::ScriptHost => &["vbs", "vbe", "js", "jse", "wsf"],
        }
    }

    /// Whether the option `arg` takes the next argument as its value. An
    /// option that only takes one after `=` must not be here: its script would
    /// be skipped and the script's first argument shown.
    fn takes_value(self, arg: &str) -> bool {
        // Node accepts underscores in place of dashes in long option names.
        if self == Self::Node && arg.starts_with("--") && arg.contains('_') {
            return self.takes_value(&arg.replace('_', "-"));
        }
        match self {
            Self::Python => arg == "--check-hash-based-pycs",
            Self::Node => matches!(
                arg,
                "-r" | "--require"
                    | "--import"
                    | "--loader"
                    | "--experimental-loader"
                    | "-C"
                    | "--conditions"
                    | "--env-file"
                    | "--env-file-if-exists"
                    | "--title"
                    | "--input-type"
                    | "--inspect-port"
                    | "--debug-port"
                    | "--watch-path"
                    | "--icu-data-dir"
                    | "--openssl-config"
                    | "--diagnostic-dir"
                    | "--redirect-warnings"
                    | "--disable-warning"
                    | "--unhandled-rejections"
                    | "--dns-result-order"
                    | "--max-http-header-size"
                    | "--report-dir"
                    | "--report-directory"
                    | "--report-filename"
                    | "--report-signal"
                    | "--cpu-prof-dir"
                    | "--cpu-prof-name"
                    | "--cpu-prof-interval"
                    | "--heap-prof-dir"
                    | "--heap-prof-name"
                    | "--heap-prof-interval"
                    | "--heapsnapshot-signal"
                    | "--heapsnapshot-near-heap-limit"
                    | "--localstorage-file"
                    | "--secure-heap"
                    | "--secure-heap-min"
                    | "--tls-cipher-list"
                    | "--tls-keylog"
                    | "--trace-event-categories"
                    | "--trace-event-file-pattern"
                    | "--test-concurrency"
                    | "--test-global-setup"
                    | "--experimental-test-tag-filter"
                    | "--test-coverage-include"
                    | "--test-coverage-exclude"
                    | "--test-name-pattern"
                    | "--test-skip-pattern"
                    | "--test-reporter"
                    | "--test-reporter-destination"
                    | "--test-shard"
                    | "--test-timeout"
                    | "--allow-fs-read"
                    | "--allow-fs-write"
            ),
            Self::Bun => matches!(
                arg,
                "-r" | "--preload"
                    | "--require"
                    | "--import"
                    | "--cwd"
                    | "--env-file"
                    | "--conditions"
                    | "--title"
                    | "--port"
                    | "-d"
                    | "--define"
                    | "-l"
                    | "--loader"
                    | "--tsconfig-override"
                    | "--main-fields"
                    | "--extension-order"
                    | "--install"
                    | "-F"
                    | "--filter"
                    | "--shell"
                    | "--max-http-header-size"
                    | "--dns-result-order"
                    | "--unhandled-rejections"
                    | "--console-depth"
            ),
            Self::Deno => matches!(
                arg,
                "-c" | "--config"
                    | "--import-map"
                    | "--lock"
                    | "--preload"
                    | "--import"
                    | "--conditions"
                    | "--location"
                    | "--seed"
                    | "--cert"
                    | "--ext"
                    | "-L"
                    | "--log-level"
            ),
            // The launcher's own list: `IsWhiteSpaceOption` in the JDK's java.c.
            Self::Java => matches!(
                arg,
                "-cp"
                    | "-classpath"
                    | "--class-path"
                    | "-p"
                    | "--module-path"
                    | "--upgrade-module-path"
                    | "--add-modules"
                    | "--add-opens"
                    | "--add-exports"
                    | "--add-reads"
                    | "--limit-modules"
                    | "--patch-module"
                    | "--enable-native-access"
                    | "--enable-final-field-mutation"
                    | "--illegal-native-access"
                    | "--illegal-final-field-mutation"
                    | "--sun-misc-unsafe-memory-access"
                    | "--finalization"
                    | "--source"
            ),
            Self::DotNet => matches!(
                arg,
                "--runtimeconfig"
                    | "--depsfile"
                    | "--additionalprobingpath"
                    | "--additional-deps"
                    | "--fx-version"
                    | "--roll-forward"
            ),
            Self::PowerShell | Self::ScriptHost => false,
        }
    }
}

/// The script, module or jar that `exe` runs with `command_line`, such as
/// `chroma-mcp` or `claude-mem (worker-service)`. `None` for any other program
/// and when the command line does not name one.
pub fn running(exe: &str, command_line: &str) -> Option<String> {
    let kind = Kind::of(exe)?;
    let args = split(command_line);
    let args = &args[after_image(exe, &args)..];
    match kind {
        Kind::Python => python(args),
        Kind::PowerShell => powershell(args, stem(exe).eq_ignore_ascii_case("pwsh")),
        Kind::Java => java(args),
        Kind::Node | Kind::Bun | Kind::Deno | Kind::DotNet | Kind::ScriptHost => {
            first_script(kind, args)
        }
    }
}

/// Whether the program at `path` is there to run other files: an interpreter,
/// or one of Windows' own launchers.
pub fn runs_other_files(path: &str) -> bool {
    Kind::of(path).is_some() || is_one_of(LAUNCHERS, stem(path))
}

/// Where the arguments start: some programs are started with an unquoted path
/// that has spaces, which splits it.
fn after_image(exe: &str, args: &[String]) -> usize {
    match args.first() {
        None => 0,
        Some(first) if stem(first).eq_ignore_ascii_case(stem(exe)) => 1,
        Some(_) => args
            .iter()
            .take(6)
            .position(|a| file_name(a).eq_ignore_ascii_case(exe))
            .map_or(1, |i| i + 1),
    }
}

/// Python's own option rules: letters can be joined, and the value of `-c`,
/// `-m`, `-W` and `-X` is the rest of the argument or the next one.
fn python(args: &[String]) -> Option<String> {
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let Some(letters) = arg.strip_prefix('-') else {
            return script(Kind::Python, arg);
        };
        if letters.is_empty() {
            return None; // Reads the program from its input.
        }
        if arg == "--" {
            return script(Kind::Python, args.next()?);
        }
        if letters.starts_with('-') {
            if matches!(
                arg.as_str(),
                "--version" | "--help" | "--help-env" | "--help-xoptions" | "--help-all"
            ) {
                return None;
            }
            if Kind::Python.takes_value(arg) {
                args.next();
            }
            continue;
        }
        for (at, letter) in letters.char_indices() {
            let rest = &letters[at + letter.len_utf8()..];
            match letter {
                'c' | 'h' | '?' => return None,
                'V' if !rest.starts_with(':') => return None,
                'm' => {
                    let module = if rest.is_empty() { args.next()? } else { rest };
                    return identifier(module).and_then(label);
                }
                'W' | 'X' => {
                    if rest.is_empty() {
                        args.next();
                    }
                    break;
                }
                // The launcher's version choice: -3.12, -V:3.12.
                'V' | '0'..='9' => break,
                _ => {}
            }
        }
    }
    None
}

fn java(args: &[String]) -> Option<String> {
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if arg == "-jar" {
            return script(Kind::Java, args.next()?);
        } else if arg == "-m" || arg == "--module" || arg.starts_with("--module=") {
            let value = match arg.strip_prefix("--module=") {
                Some(value) => value,
                None => args.next()?,
            };
            let module = value.split('/').next()?;
            return identifier(module).and_then(label);
        } else if matches!(
            arg.as_str(),
            "-version"
                | "--version"
                | "-help"
                | "-h"
                | "-?"
                | "--help"
                | "--help-extra"
                | "-X"
                | "--list-modules"
                | "--validate-modules"
                | "--describe-module"
                | "-d"
        ) || arg.starts_with("--describe-module=")
        {
            return None;
        } else if Kind::Java.takes_value(arg) {
            args.next();
        } else if arg.starts_with('@') {
            return None; // A file of options, which may name the class too.
        } else if !arg.starts_with('-') {
            // A source file, or the main class with its package.
            return script(Kind::Java, arg)
                .or_else(|| from_path(&identifier(arg)?.replace('.', "/"), false));
        }
    }
    None
}

/// PowerShell takes any unambiguous start of an option's name.
fn powershell(args: &[String], file_by_default: bool) -> Option<String> {
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let Some(option) = arg
            .strip_prefix("--")
            .or_else(|| arg.strip_prefix(['-', '/']))
        else {
            // Windows PowerShell takes it as a command, which may have arguments.
            return (file_by_default || !arg.contains(char::is_whitespace))
                .then(|| script(Kind::PowerShell, arg))
                .flatten();
        };
        let option = option.to_lowercase();
        let starts = |name: &str| !option.is_empty() && name.starts_with(&option);
        if starts("file") {
            return script(Kind::PowerShell, args.next()?);
        } else if starts("commandwithargs")
            || starts("encodedcommand")
            || matches!(option.as_str(), "ec" | "cwa")
        {
            return None;
        } else if [
            "configurationfile",
            "configurationname",
            "custompipename",
            "encodedarguments",
            "executionpolicy",
            "inputformat",
            "outputformat",
            "psconsolefile",
            "settingsfile",
            "version",
            "windowstyle",
            "workingdirectory",
        ]
        .iter()
        .any(|name| starts(name))
            || matches!(option.as_str(), "ep" | "wd")
        {
            args.next();
        }
    }
    None
}

/// The first argument that is no option, if it is a script.
fn first_script(kind: Kind, args: &[String]) -> Option<String> {
    let mut args = args.iter().peekable();
    if matches!(kind, Kind::Bun | Kind::Deno)
        && let Some(verb) = args.next_if(|a| matches!(a.as_str(), "run" | "x" | "task"))
    {
        let next = args.peek()?;
        if !next.starts_with('-') && extension(next).is_none() {
            // A task of the project or a package, not a file.
            let is_path = verb == "run" && next.contains(['/', '\\']);
            return (!is_path && !next.contains(char::is_whitespace))
                .then(|| label(next))
                .flatten();
        }
    }
    if kind == Kind::DotNet {
        args.next_if(|a| *a == "exec");
    }
    while let Some(arg) = args.next() {
        if kind == Kind::Node
            && (matches!(
                arg.as_str(),
                "-" | "--run" | "-v" | "--version" | "-h" | "--help"
            ) || arg.starts_with("--run="))
        {
            // Stdin, package tasks and informational modes have no script operand.
            return None;
        } else if kind.takes_value(arg) {
            args.next();
        } else if matches!(kind, Kind::Node | Kind::Bun | Kind::Deno) && is_inline_code(arg) {
            return None;
        } else if !(arg.starts_with('-') || kind == Kind::ScriptHost && arg.starts_with("//")) {
            return script(kind, arg);
        }
    }
    None
}

/// Node's and Bun's options whose value is code: `-e`, `-p`, `-pe` ...
fn is_inline_code(arg: &str) -> bool {
    let option = arg.split('=').next().unwrap_or(arg);
    matches!(option, "-e" | "-p" | "-pe" | "-ep" | "--eval" | "--print")
}

/// The label of `path` if it is a file that `kind` runs.
fn script(kind: Kind, path: &str) -> Option<String> {
    // What follows an address's path can be a token with a slash in it.
    if path.contains("://") && path.contains(['?', '#']) {
        return None;
    }
    let extension = extension(path)?;
    kind.scripts()
        .iter()
        .any(|e| extension.eq_ignore_ascii_case(e))
        .then(|| from_path(path, true))
        .flatten()
}

/// The file's name without its extension, after its project's folder if the
/// name is a generic one.
fn from_path(path: &str, has_extension: bool) -> Option<String> {
    let file = file_name(path);
    let name = if has_extension { stem(file) } else { file };
    // An address can hold a user name or a token, so only its file is named.
    if !is_one_of(GENERIC, name) || path.contains("://") {
        return label(name);
    }
    let folders: Vec<&str> = path
        .strip_suffix(file)?
        .split(['/', '\\'])
        .filter(|f| !f.is_empty())
        .collect();
    let project = (0..folders.len())
        .rev()
        .take(MAX_FOLDERS)
        // A user's own folder is no project, nor is anything above it.
        .take_while(|&i| i == 0 || !folders[i - 1].eq_ignore_ascii_case("Users"))
        .map(|i| folders[i])
        .find(|f| names_a_project(f));
    match project {
        Some(folder) => label(&format!("{folder} ({name})")),
        None => label(name),
    }
}

fn names_a_project(folder: &str) -> bool {
    let version = folder.strip_prefix(['v', 'V']).unwrap_or(folder);
    !(is_one_of(INNER_FOLDERS, folder)
        || version.starts_with(|c: char| c.is_ascii_digit()) && version.contains('.')
        || version.chars().all(|c| c.is_ascii_digit())
        || is_target_framework(folder)
        || is_hash(folder)
        || folder.contains(':')
        || folder.chars().all(|c| c == '.')
        || folder.eq_ignore_ascii_case("Users"))
}

/// .NET's output folders: `net8.0`, `net10.0-windows` ...
fn is_target_framework(folder: &str) -> bool {
    folder.split_at_checked(3).is_some_and(|(prefix, v)| {
        prefix.eq_ignore_ascii_case("net")
            && v.starts_with(|c: char| c.is_ascii_digit())
            && v.contains('.')
    })
}

/// A package cache's folder, named by a hash.
fn is_hash(folder: &str) -> bool {
    let any = |test: fn(&char) -> bool| folder.chars().any(|c| test(&c));
    folder.len() >= 16
        && folder
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        && any(char::is_ascii_digit)
        && (folder.chars().all(|c| c.is_ascii_hexdigit())
            || any(char::is_ascii_uppercase) && any(char::is_ascii_lowercase))
}

/// `name` as a module or class name.
fn identifier(name: &str) -> Option<&str> {
    let valid = |c: char| c.is_alphanumeric() || matches!(c, '_' | '.' | '$' | '-');
    (name.starts_with(|c: char| c.is_alphabetic() || c == '_') && name.chars().all(valid))
        .then_some(name)
}

/// `name`, shortened, unless it holds characters that code or an address has
/// and names rarely do.
fn label(name: &str) -> Option<String> {
    let plain = |c: char| {
        c.is_alphanumeric()
            || matches!(c, ' ' | '.' | '_' | '-' | '+' | '@' | '/' | '$' | '(' | ')')
    };
    (!name.trim().is_empty() && name.chars().all(plain))
        .then(|| name.chars().take(MAX_CHARS).collect())
}

fn is_one_of(names: &[&str], name: &str) -> bool {
    names.iter().any(|n| n.eq_ignore_ascii_case(name))
}

fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

fn stem(path: &str) -> &str {
    let file = file_name(path);
    match file.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem,
        _ => file,
    }
}

fn extension(path: &str) -> Option<&str> {
    let (stem, extension) = file_name(path).rsplit_once('.')?;
    (!stem.is_empty()).then_some(extension)
}

/// Splits a command line as Windows programs do (`CommandLineToArgvW`):
/// quotes group, and backslashes escape only before a quote.
fn split(line: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut arg: Option<String> = None;
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            ' ' | '\t' if !quoted => args.extend(arg.take()),
            '"' => {
                let arg = arg.get_or_insert_default();
                if quoted && chars.next_if_eq(&'"').is_some() {
                    arg.push('"');
                } else {
                    quoted = !quoted;
                }
            }
            '\\' => {
                let mut slashes = 1;
                while chars.next_if_eq(&'\\').is_some() {
                    slashes += 1;
                }
                let arg = arg.get_or_insert_default();
                if chars.peek() == Some(&'"') {
                    arg.extend(std::iter::repeat_n('\\', slashes / 2));
                    if slashes % 2 == 1 {
                        arg.extend(chars.next());
                    }
                } else {
                    arg.extend(std::iter::repeat_n('\\', slashes));
                }
            }
            c => arg.get_or_insert_default().push(c),
        }
    }
    args.extend(arg);
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn framework_folders_ignore_windows_casing() {
        check(
            "dotnet.exe",
            "C:/Shop/bin/NET8.0/app.dll",
            Some("Shop (app)"),
        );
        check(
            "dotnet.exe",
            "C:/Shop/bin/Net9.0-windows/app.dll",
            Some("Shop (app)"),
        );
        check("dotnet.exe", "C:/Shop/bin/NET8.0/tool.dll", Some("tool"));
    }

    #[test]
    fn launchers_and_interpreters_run_other_files() {
        for path in [
            r"C:\Windows\System32\rundll32.exe",
            "CMD.EXE",
            r"C:\Python\pythonw.exe",
            r"C:\Program Files\PowerShell\7\pwsh.exe",
        ] {
            assert!(runs_other_files(path), "{path}");
        }
        for path in [r"C:\cmd\app.exe", "cmdagent.exe", "notepad.exe", ""] {
            assert!(!runs_other_files(path), "{path}");
        }
    }

    #[test]
    fn python_lookalikes_are_not_interpreters() {
        check("pythonwww.exe", "tool.py", None);
        check("pythonwww.exe", "arg.py", None);
        check("pythonwww.exe", "main.exe", None);
    }

    #[test]
    fn node_coverage_filters_are_not_script_names() {
        check(
            "node.exe",
            "--test-coverage-include pattern.js tool.js",
            Some("tool"),
        );
        check(
            "node.exe",
            "--test-coverage-exclude pattern.js tool.js",
            Some("tool"),
        );
        check(
            "node.exe",
            "--test-coverage-include pattern.js -e sample.js",
            None,
        );
    }

    #[test]
    fn java_equals_module_does_not_consume_the_program_argument() {
        check(
            "java.exe",
            "--module=demo.app/Main sample",
            Some("demo.app"),
        );
        check("java.exe", "--module=demo.app", Some("demo.app"));
        check("java.exe", "--module= sample", None);
    }

    #[test]
    fn double_dash_powershell_commands_hide_inline_code() {
        check("pwsh.exe", "--command sample.ps1", None);
        check("pwsh.exe", "--file tool.ps1", Some("tool"));
        check("pwsh.exe", "--CommandWithArgs sample.ps1", None);
    }

    #[track_caller]
    fn check(exe: &str, arguments: &str, expected: Option<&str>) {
        let line = format!(r#""C:\Program Files\x\{exe}" {arguments}"#);
        assert_eq!(running(exe, &line).as_deref(), expected, "{line}");
    }

    #[test]
    fn scripts_modules_and_jars_name_an_interpreter() {
        for (exe, arguments, expected) in [
            (
                "python.exe",
                r"C:\work\train_model.py --epochs 3",
                "train_model",
            ),
            (
                "python.exe",
                r#""C:\my env\Scripts\chroma-mcp.exe" --x"#,
                "chroma-mcp",
            ),
            ("python3.12.exe", "-u -X utf8 -W ignore tool.py", "tool"),
            ("python.exe", "-m http.server 8000", "http.server"),
            ("python.exe", "-um pip install x", "pip"),
            ("py.exe", "-3.12 tool.py", "tool"),
            (
                "node.exe",
                r"--max-old-space-size=4096 C:\p\vite.js",
                "vite",
            ),
            (
                "node.exe",
                r"-r C:\p\hook.js C:\p\build-site.mjs",
                "build-site",
            ),
            ("bun.exe", "run dev", "dev"),
            ("bun.exe", "--watch tasks.ts", "tasks"),
            (
                "deno.exe",
                "run --allow-net https://x.org/file_server.ts",
                "file_server",
            ),
            (
                "java.exe",
                r"-Xmx2g -jar C:\srv\paper-1.21.jar nogui",
                "paper-1.21",
            ),
            (
                "java.exe",
                r"--add-opens java.base/java.lang=ALL-UNNAMED -cp C:\g\a.jar org.gradle.launcher.daemon.bootstrap.GradleDaemon 8.14",
                "GradleDaemon",
            ),
            (
                "javaw.exe",
                "-m org.example.app/org.example.Main",
                "org.example.app",
            ),
            ("dotnet.exe", r"exec --depsfile a.json C:\p\Api.dll", "Api"),
            (
                "powershell.exe",
                r"-NoProfile -ex Bypass -File C:\s\backup.ps1 -Key k",
                "backup",
            ),
            (
                "powershell.exe",
                r#"-File "C:\my scripts\backup.ps1""#,
                "backup",
            ),
            ("pwsh.exe", r"C:\s\backup.ps1", "backup"),
            ("java.exe", "--limit-modules java.base -jar x.jar", "x"),
            (
                "java.exe",
                "--enable-native-access ALL-UNNAMED -jar x.jar",
                "x",
            ),
            ("java.exe", "--patch-module a=b.jar -jar x.jar", "x"),
            ("wscript.exe", r"//B C:\s\logon.vbs", "logon"),
            ("PYTHON.EXE", "TOOL.PY", "TOOL"),
        ] {
            check(exe, arguments, Some(expected));
        }
    }

    #[test]
    fn generic_file_names_take_their_projects_folder() {
        for (exe, arguments, expected) in [
            (
                "bun.exe",
                r#""C:\Users\me\claude-mem\15.18.3\scripts\worker-service.cjs""#,
                "claude-mem (worker-service)",
            ),
            ("node.exe", r"C:\code\shop\dist\index.js", "shop (index)"),
            ("node.exe", "C:/code/shop/src/server.js", "shop (server)"),
            (
                "python.exe",
                r"C:\uv\mytool\archive-v0\Ab3dEf6hIj9kLm2n\main.py",
                "mytool (main)",
            ),
            (
                "dotnet.exe",
                r"C:\code\Shop\bin\Debug\net8.0\app.dll",
                "Shop (app)",
            ),
            ("java.exe", "-cp x.jar org.example.Main", "example (Main)"),
            // Nothing but the drive and the user's own folder.
            ("python.exe", r"C:\Users\jane\main.py", "main"),
            ("python.exe", r"C:\Users\jane\app\main.py", "main"),
            ("python.exe", r"C:\main.py", "main"),
            ("python.exe", "main.py", "main"),
            ("python.exe", r"..\main.py", "main"),
        ] {
            check(exe, arguments, Some(expected));
        }
    }

    #[test]
    fn arguments_and_inline_code_are_never_shown() {
        for (exe, arguments) in [
            ("python.exe", ""),
            ("python.exe", "-"),
            ("python.exe", r#"-c "token='secret'" secret.py"#),
            ("python.exe", "-Ic secret.py"),
            ("python.exe", "-m secret=1"),
            ("node.exe", r#"-e "secret" x.js"#),
            ("node.exe", "--eval secret.js"),
            ("node.exe", "--eval=secret.js"),
            ("node.exe", "-pe secret.js"),
            // The value of an option not known here.
            ("node.exe", "--token secret app.js"),
            ("deno.exe", "run https://x.org/x.ts?token=secret"),
            ("deno.exe", "eval secret.js"),
            ("deno.exe", "run https://x.org/?token=ab/secret.ts"),
            ("deno.exe", "run https://x.org/x.ts#ab/secret.ts"),
            ("node.exe", "--eval=code secret.js"),
            ("node.exe", "--print=code secret.js"),
            ("java.exe", "@args.txt secretword"),
            ("java.exe", "-cp a.jar @args.txt secretword"),
            ("pwsh.exe", "-CommandWithArgs secret.ps1"),
            ("pwsh.exe", "-cwa secret.ps1"),
            ("java.exe", "-jar"),
            ("java.exe", "pass:secret"),
            ("dotnet.exe", "run --password secret"),
            ("powershell.exe", r#"-Command "secret; x.ps1""#),
            ("powershell.exe", "-c secret.ps1"),
            ("powershell.exe", "-enc c2VjcmV0.ps1"),
            ("powershell.exe", "-NoP -W Hidden -e c2VjcmV0"),
            ("powershell.exe", r#""$k='secret'; .\x.ps1; $k.ps1""#),
            ("powershell.exe", r#""login secret x.ps1""#),
            ("bun.exe", r#"run "deploy secret""#),
            ("bun.exe", r#"x "tool secret""#),
            ("deno.exe", r#"task "deploy secret""#),
            // These print something or run a package's task, not a script.
            ("python.exe", "-V secret.py"),
            ("python.exe", "--help secret.py"),
            ("node.exe", "--version secret.js"),
            ("node.exe", "--run build secret.js"),
            ("java.exe", "-d java.base secret.jar"),
            ("java.exe", "--describe-module=java.base secret.jar"),
            // Not an interpreter.
            ("chrome.exe", "secret.js"),
            ("pythonista.exe", "secret.py"),
            ("cmd.exe", "/c secret.cmd"),
        ] {
            check(exe, arguments, None);
        }
        let from_address = running("deno.exe", "deno run https://secret@x.org/main.ts");
        assert_eq!(from_address.as_deref(), Some("main"));
    }

    #[test]
    fn python_options_end_before_a_dash_prefixed_script() {
        check("python.exe", "-- -tool.py sample.py", Some("-tool"));
        check("python.exe", "-u -- -m.py sample.py", Some("-m"));
        check("python.exe", "-- - sample.py", None);
        check("python.exe", "--", None);
    }

    #[test]
    fn node_stdin_arguments_are_not_script_names() {
        check("node.exe", "- sample.js", None);
        check("node.exe", "--require hook.js - sample.js", None);
        check("node.exe", "-- - sample.js", None);
    }

    #[test]
    fn an_options_value_is_not_taken_for_the_script() {
        for (exe, arguments, expected) in [
            ("node.exe", "--title secret.js tool.js", "tool"),
            ("node.exe", "--title=secret.js tool.js", "tool"),
            ("node.exe", "--redirect_warnings sample.js tool.js", "tool"),
            ("node.exe", "--test-global-setup setup.js tool.js", "tool"),
            // The launcher's choice of a version, not a question for it.
            ("py.exe", "-V:3.12 tool.py", "tool"),
            // PowerShell 7 takes a file here, Windows PowerShell a command.
            ("pwsh.exe", r#""C:\My Tools\tool.ps1""#, "tool"),
            ("bun.exe", "--title secret.js tool.js", "tool"),
            // These take no value here, so the script comes right after them.
            ("node.exe", "-c tool.js secret.js", "tool"),
            (
                "node.exe",
                "--experimental-config-file tool.js secret.js",
                "tool",
            ),
            ("deno.exe", "run -r tool.ts secret.ts", "tool"),
            ("deno.exe", "run --env-file tool.ts secret.ts", "tool"),
            ("deno.exe", "run -c deno.json tool.ts secret.ts", "tool"),
            ("deno.exe", "run --lock secret.ts tool.ts", "tool"),
        ] {
            check(exe, arguments, Some(expected));
        }
    }

    #[test]
    fn an_unquoted_program_path_with_spaces_is_no_argument() {
        for (line, expected) in [
            (r"C:\Program Files\Py\python.exe C:\a\tool.py", Some("tool")),
            (r"C:\Program Files\Py\python.exe", None),
            ("python tool.py", Some("tool")),
            ("", None),
        ] {
            assert_eq!(running("python.exe", line).as_deref(), expected, "{line}");
        }
    }

    #[test]
    fn long_names_are_cut_between_characters() {
        let name = running("python.exe", &format!("python {}.py", "ä".repeat(200)));
        assert_eq!(name.unwrap(), "ä".repeat(MAX_CHARS));
    }

    #[test]
    fn command_lines_split_as_windows_does() {
        for (line, expected) in [
            (r#"a "b c"  d"#, vec!["a", "b c", "d"]),
            (r#""C:\a b\\" c"#, vec![r"C:\a b\", "c"]),
            (r#"a\"b c\\d"#, vec![r#"a"b"#, r"c\\d"]),
            (r#"a "" "b""c""#, vec!["a", "", r#"b"c"#]),
        ] {
            assert_eq!(split(line), expected, "{line}");
        }
    }
}
