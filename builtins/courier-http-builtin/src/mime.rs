use std::path::Path;

use marquage::Map;

/// Resolves the MIME type for the given path using the configured table.
pub(crate) fn mime_type(mime_types: &Map, path: &Path) -> String {
  path
    .extension()
    .and_then(|extension| extension.to_str())
    .map(str::to_ascii_lowercase)
    .and_then(|extension| {
      mime_types
        .get(extension.as_str())
        .and_then(|value| value.as_string_ref())
        .cloned()
    })
    .unwrap_or_else(|| "application/octet-stream".to_string())
}

/// Builds the default extension-to-MIME-type table.
pub(crate) fn default_mime_types() -> Map {
  let mut map = Map::new();
  map.insert("html".into(), "text/html".into());
  map.insert("htm".into(), "text/html".into());
  map.insert("shtml".into(), "text/html".into());
  map.insert("css".into(), "text/css".into());
  map.insert("xml".into(), "text/xml".into());
  map.insert("gif".into(), "image/gif".into());
  map.insert("jpeg".into(), "image/jpeg".into());
  map.insert("jpg".into(), "image/jpeg".into());
  map.insert("js".into(), "application/javascript".into());
  map.insert("atom".into(), "application/atom+xml".into());
  map.insert("rss".into(), "application/rss+xml".into());

  map.insert("mml".into(), "text/mathml".into());
  map.insert("txt".into(), "text/plain".into());
  map.insert("jad".into(), "text/vnd.sun.j2me.app-descriptor".into());
  map.insert("wml".into(), "text/vnd.wap.wml".into());
  map.insert("htc".into(), "text/x-component".into());

  map.insert("avif".into(), "image/avif".into());
  map.insert("png".into(), "image/png".into());
  map.insert("svg".into(), "image/svg+xml".into());
  map.insert("svgz".into(), "image/svg+xml".into());
  map.insert("tif".into(), "image/tiff".into());
  map.insert("tiff".into(), "image/tiff".into());
  map.insert("wbmp".into(), "image/vnd.wap.wbmp".into());
  map.insert("webp".into(), "image/webp".into());
  map.insert("ico".into(), "image/x-icon".into());
  map.insert("jng".into(), "image/x-jng".into());
  map.insert("bmp".into(), "image/x-ms-bmp".into());

  map.insert("woff".into(), "font/woff".into());
  map.insert("woff2".into(), "font/woff2".into());

  map.insert("jar".into(), "application/java-archive".into());
  map.insert("war".into(), "application/java-archive".into());
  map.insert("ear".into(), "application/java-archive".into());
  map.insert("json".into(), "application/json".into());
  map.insert("hqx".into(), "application/mac-binhex40".into());
  map.insert("doc".into(), "application/msword".into());
  map.insert("pdf".into(), "application/pdf".into());
  map.insert("ps".into(), "application/postscript".into());
  map.insert("eps".into(), "application/postscript".into());
  map.insert("ai".into(), "application/postscript".into());
  map.insert("rtf".into(), "application/rtf".into());
  map.insert("m3u8".into(), "application/vnd.apple.mpegurl".into());
  map.insert("kml".into(), "application/vnd.google-earth.kml+xml".into());
  map.insert("kmz".into(), "application/vnd.google-earth.kmz".into());
  map.insert("xls".into(), "application/vnd.ms-excel".into());
  map.insert("eot".into(), "application/vnd.ms-fontobject".into());
  map.insert("ppt".into(), "application/vnd.ms-powerpoint".into());
  map
    .insert("odg".into(), "application/vnd.oasis.opendocument.graphics".into());
  map.insert(
    "odp".into(),
    "application/vnd.oasis.opendocument.presentation".into(),
  );
  map.insert(
    "ods".into(),
    "application/vnd.oasis.opendocument.spreadsheet".into(),
  );
  map.insert("odt".into(), "application/vnd.oasis.opendocument.text".into());
  map.insert(
    "pptx".into(),
    "application/vnd.openxmlformats-officedocument.presentationml.presentation"
      .into(),
  );
  map.insert(
    "xlsx".into(),
    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet".into(),
  );
  map.insert(
    "docx".into(),
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
      .into(),
  );
  map.insert("wmlc".into(), "application/vnd.wap.wmlc".into());
  map.insert("wasm".into(), "application/wasm".into());
  map.insert("7z".into(), "application/x-7z-compressed".into());
  map.insert("cco".into(), "application/x-cocoa".into());
  map.insert("jardiff".into(), "application/x-java-archive-diff".into());
  map.insert("jnlp".into(), "application/x-java-jnlp-file".into());
  map.insert("run".into(), "application/x-makeself".into());
  map.insert("pl".into(), "application/x-perl".into());
  map.insert("pm".into(), "application/x-perl".into());
  map.insert("prc".into(), "application/x-pilot".into());
  map.insert("pdb".into(), "application/x-pilot".into());
  map.insert("rar".into(), "application/x-rar-compressed".into());
  map.insert("rpm".into(), "application/x-redhat-package-manager".into());
  map.insert("sea".into(), "application/x-sea".into());
  map.insert("swf".into(), "application/x-shockwave-flash".into());
  map.insert("sit".into(), "application/x-stuffit".into());
  map.insert("tcl".into(), "application/x-tcl".into());
  map.insert("tk".into(), "application/x-tcl".into());
  map.insert("der".into(), "application/x-x509-ca-cert".into());
  map.insert("pem".into(), "application/x-x509-ca-cert".into());
  map.insert("crt".into(), "application/x-x509-ca-cert".into());
  map.insert("xpi".into(), "application/x-xpinstall".into());
  map.insert("xhtml".into(), "application/xhtml+xml".into());
  map.insert("xspf".into(), "application/xspf+xml".into());
  map.insert("zip".into(), "application/zip".into());

  map.insert("bin".into(), "application/octet-stream".into());
  map.insert("exe".into(), "application/octet-stream".into());
  map.insert("dll".into(), "application/octet-stream".into());
  map.insert("deb".into(), "application/octet-stream".into());
  map.insert("dmg".into(), "application/octet-stream".into());
  map.insert("iso".into(), "application/octet-stream".into());
  map.insert("img".into(), "application/octet-stream".into());
  map.insert("msi".into(), "application/octet-stream".into());
  map.insert("msp".into(), "application/octet-stream".into());
  map.insert("msm".into(), "application/octet-stream".into());

  map.insert("mid".into(), "audio/midi".into());
  map.insert("midi".into(), "audio/midi".into());
  map.insert("kar".into(), "audio/midi".into());
  map.insert("mp3".into(), "audio/mpeg".into());
  map.insert("ogg".into(), "audio/ogg".into());
  map.insert("m4a".into(), "audio/x-m4a".into());
  map.insert("ra".into(), "audio/x-realaudio".into());

  map.insert("3gpp".into(), "video/3gpp".into());
  map.insert("3gp".into(), "video/3gpp".into());
  map.insert("ts".into(), "video/mp2t".into());
  map.insert("mp4".into(), "video/mp4".into());
  map.insert("mpeg".into(), "video/mpeg".into());
  map.insert("mpg".into(), "video/mpeg".into());
  map.insert("mov".into(), "video/quicktime".into());
  map.insert("webm".into(), "video/webm".into());
  map.insert("flv".into(), "video/x-flv".into());
  map.insert("m4v".into(), "video/x-m4v".into());
  map.insert("mng".into(), "video/x-mng".into());
  map.insert("asx".into(), "video/x-ms-asf".into());
  map.insert("asf".into(), "video/x-ms-asf".into());
  map.insert("wmv".into(), "video/x-ms-wmv".into());
  map.insert("avi".into(), "video/x-msvideo".into());

  map
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn resolves_mime_types_case_insensitively() {
    let config =
      crate::config::Config { mime_types: Map::new(), ..Default::default() };

    assert_eq!(
      mime_type(&config.mime_types, Path::new("file.unknown")),
      "application/octet-stream"
    );
    assert_eq!(
      mime_type(
        &crate::config::Config::default().mime_types,
        Path::new("A.TXT")
      ),
      "text/plain"
    );
  }
}
