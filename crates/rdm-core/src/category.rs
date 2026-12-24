use serde::{Deserialize, Serialize};

/// A file type group with its own folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Category {
    /// Stable key used by the UI for the icon and translated label.
    pub key: String,
    /// Sub folder name under the download folder.
    pub folder: String,
    /// Lower-case extensions without the dot.
    pub extensions: Vec<String>,
}

fn cat(key: &str, folder: &str, exts: &str) -> Category {
    Category {
        key: key.into(),
        folder: folder.into(),
        extensions: exts.split_whitespace().map(String::from).collect(),
    }
}

pub fn default_categories() -> Vec<Category> {
    vec![
        cat("video", "Video", "mp4 mkv webm avi mov wmv flv m4v mpg mpeg 3gp ts m2ts vob"),
        cat("music", "Music", "mp3 m4a aac flac wav ogg oga opus wma alac aiff"),
        cat("document", "Documents", "pdf doc docx xls xlsx ppt pptx odt ods odp rtf txt csv epub djvu md"),
        cat("archive", "Compressed", "zip rar 7z tar gz tgz bz2 xz zst lz cab iso img"),
        cat("program", "Programs", "exe msi msix msixbundle appx apk xapk dmg pkg deb rpm appimage"),
        cat("image", "Images", "jpg jpeg png gif webp avif heic bmp svg tif tiff ico psd"),
    ]
}

/// The file types of a typed line: ".mp3, *.WAV flac" are mp3, wav and flac.
pub fn parse_extensions(text: &str) -> Vec<String> {
    let mut v: Vec<String> = vec![];
    for w in text.split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '/' | '|' | '،' | '؛')) {
        let e = w.rsplit('.').next().unwrap_or("").trim_matches('*').to_lowercase();
        if !e.is_empty() && e.len() <= 20 && !e.contains(['\\', ':', '?', '"', '<', '>', '*']) && !v.contains(&e) {
            v.push(e);
        }
    }
    v
}

/// Key used for files that match no category.
pub const OTHER: &str = "other";

/// The category a file name belongs to, if any.
pub fn category_for<'a>(categories: &'a [Category], file_name: &str) -> Option<&'a Category> {
    let lower = file_name.to_ascii_lowercase();
    // `.tar.gz` and friends: the last extension decides.
    let ext = lower.rsplit_once('.')?.1;
    categories.iter().find(|c| c.extensions.iter().any(|e| e == ext))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_typed_extensions() {
        assert_eq!(parse_extensions(" .mp3, *.WAV flac،.tar.gz ; .mp3 . "), ["mp3", "wav", "flac", "gz"]);
        assert!(parse_extensions(" , ").is_empty());
    }

    #[test]
    fn finds_by_extension() {
        let c = default_categories();
        assert_eq!(category_for(&c, "Movie.MKV").unwrap().key, "video");
        assert_eq!(category_for(&c, "a.tar.gz").unwrap().key, "archive");
        assert_eq!(category_for(&c, "setup.exe").unwrap().folder, "Programs");
        assert!(category_for(&c, "README").is_none());
        assert!(category_for(&c, "x.unknownext").is_none());
    }
}
