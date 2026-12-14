//! `Install-ViceTunes-Console.exe`: the same installer as `Install-ViceTunes.exe`, but a console
//! program. A shell (PowerShell, cmd) waits for a console program and takes its exit code; it does
//! not wait for a windowed one. Use this one in scripts and when asking for support:
//! `Install-ViceTunes-Console.exe doctor`. Without arguments it runs the text dialogue.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(vicetunes_installer::cliapp::run(&args, true));
}
