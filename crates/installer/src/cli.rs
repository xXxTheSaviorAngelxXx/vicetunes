//! Command line of `Install-ViceTunes.exe`.

use std::path::PathBuf;

pub const USAGE: &str = "\
Install-ViceTunes.exe  -  installs ViceTunes for your game

Just double-click it. It finds your game folder, shows what it will do, and asks before it does it.

For scripts and support:
  Install-ViceTunes.exe                       the guided screen (default)
  Install-ViceTunes.exe install [FOLDER...]   install or update for these game folders
  Install-ViceTunes.exe repair [FOLDER...]    put back missing or damaged ViceTunes files
  Install-ViceTunes.exe uninstall [FOLDER...] remove ViceTunes (all game folders if none given)
  Install-ViceTunes.exe doctor                check the whole setup and say what to fix
  Install-ViceTunes.exe list                  show the game folders it can find

Options:
  --all             use every game folder it finds
  --yes, -y         skip confirmation and interactive Spotify sign-in
  --no-env          do not turn on the phone switches (LARP_PHONE_SHM, LARP_PHONE_LAUNCHER)
  --remove-data     with uninstall: also delete your ViceTunes data (login, settings)
  --payload DIR     where the downloaded files are (default: next to this program)
  --help            this text

Dragging a game folder onto the program installs into it. /install and /uninstall work too.
For tests and portable setups: --local-appdata DIR, --appdata DIR, --userprofile DIR,
--env-key SUBKEY (registry key below HKEY_CURRENT_USER for the switches), --no-process-scan,
--instance NAME (shared-memory name suffix for doctor).";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Interactive,
    Install,
    Repair,
    Uninstall,
    Doctor,
    List,
    Help,
}

#[derive(Clone, Debug)]
pub struct Options {
    pub command: Command,
    pub folders: Vec<PathBuf>,
    pub all: bool,
    pub yes: bool,
    pub no_env: bool,
    pub remove_data: bool,
    pub payload: Option<PathBuf>,
    pub local_appdata: Option<PathBuf>,
    pub appdata: Option<PathBuf>,
    pub userprofile: Option<PathBuf>,
    pub env_key: Option<String>,
    pub no_process_scan: bool,
    pub instance: String,
    /// Only folders were given (a folder dropped onto the program, no command word).
    pub folders_only: bool,
}

fn command_word(arg: &str) -> Option<Command> {
    let w = arg.trim_start_matches(['/', '-']).to_ascii_lowercase();
    match w.as_str() {
        "install" | "upgrade" | "update" => Some(Command::Install),
        "repair" => Some(Command::Repair),
        "uninstall" | "remove" => Some(Command::Uninstall),
        "doctor" | "check" => Some(Command::Doctor),
        "list" | "find" => Some(Command::List),
        "help" | "h" | "?" => Some(Command::Help),
        _ => None,
    }
}

pub fn parse(args: &[String]) -> Result<Options, String> {
    let mut o = Options {
        command: Command::Interactive,
        folders: Vec::new(),
        all: false,
        yes: false,
        no_env: false,
        remove_data: false,
        payload: None,
        local_appdata: None,
        appdata: None,
        userprofile: None,
        env_key: None,
        no_process_scan: false,
        instance: String::new(),
        folders_only: false,
    };
    let mut it = args.iter().peekable();
    if let Some(first) = it.peek() {
        if let Some(c) = command_word(first) {
            o.command = c;
            it.next();
        }
    }
    while let Some(a) = it.next() {
        let value = |it: &mut std::iter::Peekable<std::slice::Iter<'_, String>>, what: &str| {
            it.next()
                .cloned()
                .ok_or_else(|| format!("{a} needs {what}"))
        };
        match a.as_str() {
            "--all" => o.all = true,
            "--yes" | "-y" | "/y" => o.yes = true,
            "--no-env" => o.no_env = true,
            "--remove-data" => o.remove_data = true,
            "--no-process-scan" => o.no_process_scan = true,
            "--payload" => o.payload = Some(value(&mut it, "a folder")?.into()),
            "--local-appdata" => o.local_appdata = Some(value(&mut it, "a folder")?.into()),
            "--appdata" => o.appdata = Some(value(&mut it, "a folder")?.into()),
            "--userprofile" => o.userprofile = Some(value(&mut it, "a folder")?.into()),
            "--env-key" => o.env_key = Some(value(&mut it, "a registry key name")?),
            "--instance" => o.instance = value(&mut it, "a name")?,
            "--help" | "-h" | "/?" => o.command = Command::Help,
            other if other.starts_with("--") => return Err(format!("unknown option {other}")),
            folder => o.folders.push(folder.into()),
        }
    }
    if o.command == Command::Interactive && !o.folders.is_empty() {
        // A folder dropped onto the program, or given without a command.
        o.command = Command::Install;
        o.folders_only = true;
    }
    Ok(o)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(args: &[&str]) -> Result<Options, String> {
        parse(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn no_arguments_is_the_guided_screen() {
        assert_eq!(p(&[]).unwrap().command, Command::Interactive);
    }

    #[test]
    fn commands_in_every_spelling() {
        for (arg, cmd) in [
            ("install", Command::Install),
            ("/install", Command::Install),
            ("--install", Command::Install),
            ("Upgrade", Command::Install),
            ("repair", Command::Repair),
            ("/uninstall", Command::Uninstall),
            ("doctor", Command::Doctor),
            ("list", Command::List),
            ("--help", Command::Help),
            ("/?", Command::Help),
        ] {
            assert_eq!(p(&[arg]).unwrap().command, cmd, "{arg}");
        }
    }

    #[test]
    fn folders_and_options() {
        let o = p(&[
            "/install",
            "D:\\Games\\Vodka",
            "--yes",
            "--no-env",
            "--payload",
            "X:\\p",
        ])
        .unwrap();
        assert_eq!(o.command, Command::Install);
        assert_eq!(o.folders, vec![PathBuf::from("D:\\Games\\Vodka")]);
        assert!(o.yes && o.no_env);
        assert_eq!(o.payload, Some(PathBuf::from("X:\\p")));
        let o = p(&["uninstall", "--remove-data", "--all"]).unwrap();
        assert!(o.remove_data && o.all && o.folders.is_empty());
    }

    #[test]
    fn a_dropped_folder_means_install() {
        let o = p(&["C:\\Games\\Vodka"]).unwrap();
        assert_eq!(o.command, Command::Install);
        assert_eq!(o.folders.len(), 1);
    }

    #[test]
    fn mistakes_are_explained() {
        assert!(p(&["--bogus"]).unwrap_err().contains("--bogus"));
        assert!(p(&["install", "--payload"]).unwrap_err().contains("needs"));
    }
}
