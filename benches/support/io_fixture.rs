use std::path::Path;

pub fn report(name: &str, path: &Path) {
    #[cfg(target_os = "linux")]
    {
        let result = std::process::Command::new("stat")
            .args(["-f", "-c", "%T", "--"])
            .arg(path)
            .output()
            .expect("stat fixture filesystem");
        assert!(result.status.success());
        let fs = std::str::from_utf8(&result.stdout).unwrap().trim();
        let storage = if matches!(fs, "tmpfs" | "ramfs") {
            "memory-backed"
        } else {
            "non-tmpfs"
        };
        eprintln!(
            "{name} warm fixture filesystem={fs} ({storage}) path={}",
            path.display()
        );
    }
    #[cfg(not(target_os = "linux"))]
    eprintln!("{name} warm fixture path={}", path.display());
}
