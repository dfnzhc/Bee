use std::{
    fs, io,
    path::{Path, PathBuf},
};

#[derive(Debug)]
pub struct Entry {
    pub path: PathBuf,
    pub directory: bool,
}

pub fn read_directory(path: &Path, assets: Option<&Path>) -> Result<Vec<Entry>, String> {
    let read = || -> io::Result<Vec<Entry>> {
        let resolved;
        let directory = if let Some(assets) = assets {
            let outside = || {
                io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "folder is outside project Assets",
                )
            };
            if !path.starts_with(assets) {
                return Err(outside());
            }
            // 使用解析后的目标读取，防止目录联接绕过 Assets 边界。
            resolved = path.canonicalize()?;
            if !resolved.starts_with(assets) {
                return Err(outside());
            }
            resolved.as_path()
        } else {
            path
        };
        let mut entries = fs::read_dir(directory)?
            .map(|entry| {
                let entry = entry?;
                Ok(Entry {
                    directory: entry.file_type()?.is_dir(),
                    path: path.join(entry.file_name()),
                })
            })
            .collect::<io::Result<Vec<_>>>()?;
        entries.sort_by(|a, b| {
            b.directory
                .cmp(&a.directory)
                .then_with(|| a.path.file_name().cmp(&b.path.file_name()))
        });
        Ok(entries)
    };
    read().map_err(|error| format!("Could not read {}: {error}", path.display()))
}
