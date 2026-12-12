//! Hermetic compile test for the curated famous-contract sample corpus under
//! `third_party/famous-contracts/samples/`.
//!
//! Unlike `famous_contracts_compile::famous_corpus_vendor_only_compile_floor`
//! (which tolerates missing transitive dependencies and only asserts a low
//! floor), every file in `samples/` is deliberately SELF-CONTAINED — any small
//! imports were inlined — so each supported file must compile with NO include
//! path. Include all supported legacy pragmas, and require emitted NEF
//! files and manifests at both optimization levels.

use std::path::{Path, PathBuf};
use std::process::Command;

fn compiler() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_neo-solc"))
}

fn samples_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("third_party/famous-contracts/samples")
}

fn iter_sol(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            iter_sol(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("sol") {
            out.push(path);
        }
    }
}

/// Compile `source` hermetically (no include paths). Returns `Ok(())` on
/// success, or `Err(first-error-line)` on failure.
fn compile_hermetic(source: &Path, level: &str) -> Result<(), String> {
    let work = tempfile::tempdir().map_err(|e| e.to_string())?;
    let outdir = work.path();
    let output = Command::new(compiler())
        .arg(source)
        .arg("-O")
        .arg(level)
        .arg("-o")
        .arg(outdir)
        .output()
        .map_err(|e| format!("failed to run compiler: {e}"));
    let produced = std::fs::read_dir(outdir).is_ok_and(|files| {
        files.flatten().any(|f| {
            let path = f.path();
            path.extension().is_some_and(|ext| ext == "nef")
                && path.with_extension("manifest.json").is_file()
        })
    });
    let output = output?;
    if output.status.success() {
        // The two verifier samples contain whole Yul programs. Keep newly
        // supported samples from silently losing behavior in future builds.
        if !matches!(
            source.file_name().and_then(|s| s.to_str()),
            Some("PlonkVerifier.sol" | "SemaphoreVerifier.sol")
        ) {
            if let Some(line) = String::from_utf8_lossy(&output.stderr)
                .lines()
                .find(|line| line.contains("assembly block compiled as no-op"))
            {
                return Err(line.to_owned());
            }
        }
        return produced
            .then_some(())
            .ok_or_else(|| "no NEF and manifest pair".into());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let first_error = stderr
        .lines()
        .find(|l| l.to_ascii_lowercase().contains("error"))
        .unwrap_or("<no error line>")
        .trim()
        .to_string();
    Err(first_error)
}

#[test]
fn famous_samples_compile_hermetically() {
    let root = samples_root();
    assert!(root.exists(), "sample corpus missing at {}", root.display());
    let compiler = compiler();
    assert!(
        compiler.exists(),
        "neo-solc binary not found at {}",
        compiler.display()
    );

    let mut files = Vec::new();
    iter_sol(&root, &mut files);
    files.sort();

    assert!(
        files.len() >= 33,
        "incomplete contract corpus: {}",
        files.len()
    );
    let mut failures = Vec::new();
    for f in &files {
        for level in ["0", "2"] {
            if let Err(err) = compile_hermetic(f, level) {
                let rel = f.strip_prefix(&root).unwrap_or(f);
                failures.push(format!("  {} -O{level} :: {}", rel.display(), err));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "hermetic compilation failed:\n{}",
        failures.join("\n")
    );
}
