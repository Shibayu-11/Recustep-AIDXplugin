#[test]
fn locked_dependencies_exclude_unmaintained_chrono() {
    let lock = include_str!("../Cargo.lock")
        .parse::<toml::Table>()
        .unwrap();
    let packages = lock["package"].as_array().unwrap();
    assert!(
        !packages
            .iter()
            .any(|pkg| pkg["name"].as_str() == Some("chrono")),
        "RUSTSEC-2026-0543: check indirect dependencies, including the cron parser"
    );
}
