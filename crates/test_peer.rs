pub fn folder() -> std::io::Result<tempfile::TempDir> {
    let dir = tempfile::tempdir()?;
    owc_keys::create(dir.path(), &owc_keys::FleetSecret::generate([1; 32]))?;
    Ok(dir)
}
