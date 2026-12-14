//! `third-party-licenses --out THIRD-PARTY.txt [--root <package>]... [--manifest-path <Cargo.toml>]`
//!
//! Lists every crate the given root packages depend on at run time (normal dependencies only, for
//! 64-bit Windows) with its licence expression and repository, followed by the licence files
//! found in each crate's source (LICENSE*, COPYING*, NOTICE*). Run by `scripts/package.ps1`.

use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

struct Pkg {
    name: String,
    version: String,
    license: String,
    repository: String,
    dir: PathBuf,
}

fn main() {
    let mut out = None;
    let mut roots = Vec::new();
    let mut manifest = String::from("Cargo.toml");
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--out" => out = it.next(),
            "--root" => roots.extend(it.next()),
            "--manifest-path" => manifest = it.next().unwrap_or(manifest),
            other => fail(&format!("unknown argument {other}")),
        }
    }
    let Some(out) = out else {
        fail("--out is required")
    };
    if roots.is_empty() {
        fail("give at least one --root <package>");
    }
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let output = Command::new(cargo)
        .args([
            "metadata",
            "--format-version",
            "1",
            "--locked",
            "--filter-platform",
            "x86_64-pc-windows-msvc",
            "--manifest-path",
        ])
        .arg(&manifest)
        .output()
        .unwrap_or_else(|e| fail(&format!("cannot run cargo: {e}")));
    if !output.status.success() {
        fail(&format!(
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    let meta: Value =
        serde_json::from_slice(&output.stdout).unwrap_or_else(|e| fail(&e.to_string()));
    let pkgs = shipped_packages(&meta, &roots).unwrap_or_else(|e| fail(&e));
    let text = render(&pkgs);
    std::fs::write(&out, text).unwrap_or_else(|e| fail(&format!("cannot write {out}: {e}")));
    println!("{} crates -> {out}", pkgs.len());
}

fn fail(msg: &str) -> ! {
    eprintln!("third-party-licenses: {msg}");
    std::process::exit(1);
}

/// The packages reachable from `roots` through normal dependencies, without the roots themselves
/// and without the workspace's own crates (path sources).
fn shipped_packages(meta: &Value, roots: &[String]) -> Result<Vec<Pkg>, String> {
    let packages = meta["packages"]
        .as_array()
        .ok_or("no packages in metadata")?;
    let by_id: HashMap<&str, &Value> = packages
        .iter()
        .filter_map(|p| Some((p["id"].as_str()?, p)))
        .collect();
    let nodes = meta["resolve"]["nodes"]
        .as_array()
        .ok_or("no resolve graph")?;
    let deps_of: HashMap<&str, Vec<&str>> = nodes
        .iter()
        .filter_map(|n| {
            let id = n["id"].as_str()?;
            let normal = n["deps"]
                .as_array()?
                .iter()
                .filter(|d| {
                    d["dep_kinds"]
                        .as_array()
                        .is_some_and(|k| k.iter().any(|k| k["kind"].is_null()))
                })
                .filter_map(|d| d["pkg"].as_str())
                .collect();
            Some((id, normal))
        })
        .collect();
    let mut todo: Vec<&str> = Vec::new();
    for r in roots {
        let id = packages
            .iter()
            .find(|p| p["name"].as_str() == Some(r) && p["source"].is_null())
            .and_then(|p| p["id"].as_str())
            .ok_or(format!("no workspace package named {r}"))?;
        todo.push(id);
    }
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    while let Some(id) = todo.pop() {
        if !seen.insert(id) {
            continue;
        }
        todo.extend(deps_of.get(id).into_iter().flatten().copied());
    }
    let mut out = Vec::new();
    for id in seen {
        let p = by_id[id];
        if p["source"].is_null() {
            continue; // our own crates
        }
        let manifest = p["manifest_path"].as_str().unwrap_or_default();
        out.push(Pkg {
            name: p["name"].as_str().unwrap_or_default().to_string(),
            version: p["version"].as_str().unwrap_or_default().to_string(),
            license: p["license"]
                .as_str()
                .unwrap_or("(none declared)")
                .to_string(),
            repository: p["repository"].as_str().unwrap_or("").to_string(),
            dir: Path::new(manifest)
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_default(),
        });
    }
    out.sort_by(|a, b| (&a.name, &a.version).cmp(&(&b.name, &b.version)));
    Ok(out)
}

/// Licence-like files directly in a crate's folder.
fn license_files(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .filter(|p| {
            let n = p
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_ascii_uppercase();
            ["LICENSE", "LICENCE", "COPYING", "NOTICE", "UNLICENSE"]
                .iter()
                .any(|k| n.starts_with(k))
        })
        .collect();
    v.sort();
    v
}

fn render(pkgs: &[Pkg]) -> String {
    let mut s = String::new();
    s.push_str("ViceTunes third-party software\n==============================\n\n");
    s.push_str(
        "ViceTunes itself is MIT licensed (see ViceTunes-MIT.txt). The programs in this download\n",
    );
    s.push_str(
        "contain the open-source crates listed below. Each one is used under the licence named\n",
    );
    s.push_str("beside it; the licence texts that come with each crate follow the list.\n\n");
    s.push_str("Summary\n-------\n\n");
    for p in pkgs {
        let _ = writeln!(
            s,
            "{} {}  [{}]  {}",
            p.name, p.version, p.license, p.repository
        );
    }
    s.push_str("\n\nLicence texts\n-------------\n");
    let mut first_seen: BTreeMap<String, String> = BTreeMap::new();
    for p in pkgs {
        let _ = write!(s, "\n\n=== {} {}  [{}] ===\n", p.name, p.version, p.license);
        if !p.repository.is_empty() {
            let _ = writeln!(s, "Source: {}", p.repository);
        }
        let files = license_files(&p.dir);
        if files.is_empty() {
            s.push_str(
                "(This crate ships no licence file; the licence above is the one it declares.)\n",
            );
        }
        for f in files {
            let Ok(bytes) = std::fs::read(&f) else {
                continue;
            };
            let text = String::from_utf8_lossy(&bytes).replace("\r\n", "\n");
            let key: String = Sha256::digest(text.trim().as_bytes())
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            let name = f
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let _ = write!(s, "\n--- {name} ---\n");
            match first_seen.get(&key) {
                Some(earlier) => {
                    let _ = writeln!(s, "(same text as {earlier})");
                }
                None => {
                    first_seen.insert(key, format!("{} {}, {name}", p.name, p.version));
                    s.push_str(text.trim_end());
                    s.push('\n');
                }
            }
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn meta(dir: &Path) -> Value {
        let m = |n: &str| {
            dir.join(n)
                .join("Cargo.toml")
                .to_string_lossy()
                .into_owned()
        };
        json!({
            "packages": [
                {"name":"app","version":"0.1.0","id":"app","source":null,"license":"MIT","manifest_path":m("app")},
                {"name":"a","version":"1.0.0","id":"a","source":"registry+x","license":"MIT","repository":"https://a","manifest_path":m("a")},
                {"name":"b","version":"2.0.0","id":"b","source":"registry+x","license":"MPL-2.0","manifest_path":m("b")},
                {"name":"devonly","version":"1.0.0","id":"devonly","source":"registry+x","license":"MIT","manifest_path":m("devonly")},
                {"name":"buildonly","version":"1.0.0","id":"buildonly","source":"registry+x","license":"MIT","manifest_path":m("buildonly")},
                {"name":"ours","version":"0.1.0","id":"ours","source":null,"license":"MIT","manifest_path":m("ours")}
            ],
            "resolve": {"nodes": [
                {"id":"app","deps":[
                    {"pkg":"a","dep_kinds":[{"kind":null}]},
                    {"pkg":"ours","dep_kinds":[{"kind":null}]},
                    {"pkg":"devonly","dep_kinds":[{"kind":"dev"}]},
                    {"pkg":"buildonly","dep_kinds":[{"kind":"build"}]}]},
                {"id":"a","deps":[{"pkg":"b","dep_kinds":[{"kind":null}]}]},
                {"id":"b","deps":[]},
                {"id":"ours","deps":[]},
                {"id":"devonly","deps":[]},
                {"id":"buildonly","deps":[]}
            ]}
        })
    }

    #[test]
    fn only_run_time_registry_crates_are_listed() {
        let d = tempfile::tempdir().unwrap();
        let pkgs = shipped_packages(&meta(d.path()), &["app".to_string()]).unwrap();
        let names: Vec<_> = pkgs.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, vec!["a", "b"]);
        assert!(shipped_packages(&meta(d.path()), &["nope".to_string()]).is_err());
    }

    #[test]
    fn licence_files_are_included_once_per_distinct_text() {
        let d = tempfile::tempdir().unwrap();
        for n in ["a", "b"] {
            std::fs::create_dir_all(d.path().join(n)).unwrap();
        }
        std::fs::write(d.path().join("a/LICENSE-MIT"), "Copyright A\r\nMIT text").unwrap();
        std::fs::write(d.path().join("a/README.md"), "not a licence").unwrap();
        std::fs::write(d.path().join("b/LICENSE"), "Copyright A\nMIT text").unwrap();
        let pkgs = shipped_packages(&meta(d.path()), &["app".to_string()]).unwrap();
        let text = render(&pkgs);
        assert!(text.contains("a 1.0.0  [MIT]  https://a"));
        assert!(text.contains("--- LICENSE-MIT ---\nCopyright A\nMIT text"));
        assert!(text.contains("(same text as a 1.0.0, LICENSE-MIT)"));
        assert!(!text.contains("not a licence"));
        assert!(text.contains("MPL-2.0"));
    }

    #[test]
    fn a_crate_without_licence_files_says_so() {
        let d = tempfile::tempdir().unwrap();
        let pkgs = shipped_packages(&meta(d.path()), &["app".to_string()]).unwrap();
        assert!(render(&pkgs).contains("ships no licence file"));
    }
}
