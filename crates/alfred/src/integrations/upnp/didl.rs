//! DIDL-Lite: parse ContentDirectory / track metadata, build play metadata.

use crate::util::xml::{self, Element};
use anyhow::Result;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Res {
    pub url: String,
    pub protocol_info: String,
    pub duration: Option<String>,
}

impl Res {
    /// MIME type from `http-get:*:audio/mpeg:*`.
    pub fn mime(&self) -> Option<String> {
        self.protocol_info.split(':').nth(2).filter(|m| m.contains('/')).map(str::to_owned)
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Object {
    pub id: String,
    pub parent_id: String,
    pub is_container: bool,
    pub title: String,
    /// `upnp:class`, e.g. `object.item.audioItem.musicTrack`.
    pub class: String,
    pub child_count: Option<u32>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub album_art: Option<String>,
    pub resources: Vec<Res>,
    /// Sonos favorites: `<r:resMD>` (DIDL of the favorite's target).
    pub res_md: Option<String>,
    /// Sonos favorites: `<r:description>`.
    pub description: Option<String>,
}

impl Object {
    pub fn url(&self) -> Option<&str> {
        self.resources.first().map(|r| r.url.as_str()).filter(|u| !u.is_empty())
    }
    pub fn mime(&self) -> Option<String> {
        self.resources.first().and_then(Res::mime)
    }
}

fn object(e: &Element) -> Object {
    let resources = e
        .children_named("res")
        .map(|r| Res {
            url: r.text.trim().to_owned(),
            protocol_info: r.attr("protocolInfo").unwrap_or("").to_owned(),
            duration: r.attr("duration").map(str::to_owned),
        })
        .collect();
    Object {
        id: e.attr("id").unwrap_or("").to_owned(),
        parent_id: e.attr("parentID").unwrap_or("").to_owned(),
        is_container: e.name.eq_ignore_ascii_case("container"),
        title: e.text_of("title").unwrap_or_default(),
        class: e.text_of("class").unwrap_or_default(),
        child_count: e.attr("childCount").and_then(|c| c.parse().ok()),
        artist: e.text_of("artist").or_else(|| e.text_of("creator")).or_else(|| e.text_of("albumArtist")),
        album: e.text_of("album"),
        album_art: e.text_of("albumArtURI"),
        resources,
        res_md: e.text_of("resMD"),
        description: e.text_of("description"),
    }
}

/// Parse a DIDL-Lite document into its top-level items and containers.
pub fn parse(didl: &str) -> Result<Vec<Object>> {
    let t = didl.trim();
    if t.is_empty() || t == "NOT_IMPLEMENTED" {
        return Ok(vec![]);
    }
    let root = xml::parse_ci(t)?;
    Ok(root.children.iter().filter(|c| c.name.eq_ignore_ascii_case("item") || c.name.eq_ignore_ascii_case("container")).map(object).collect())
}

/// Metadata for SetAVTransportURI: one item with a title and a resource.
pub fn metadata(title: &str, url: &str, mime: &str, artist: Option<&str>, art: Option<&str>) -> String {
    let class = if mime.starts_with("video/") {
        "object.item.videoItem"
    } else if mime.starts_with("image/") {
        "object.item.imageItem"
    } else {
        "object.item.audioItem.musicTrack"
    };
    let mut extra = String::new();
    if let Some(a) = artist {
        extra.push_str(&format!("<dc:creator>{0}</dc:creator><upnp:artist>{0}</upnp:artist>", xml::escape(a)));
    }
    if let Some(a) = art {
        extra.push_str(&format!("<upnp:albumArtURI>{}</upnp:albumArtURI>", xml::escape(a)));
    }
    format!(
        "<DIDL-Lite xmlns=\"urn:schemas-upnp-org:metadata-1-0/DIDL-Lite/\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:upnp=\"urn:schemas-upnp-org:metadata-1-0/upnp/\" xmlns:dlna=\"urn:schemas-dlna-org:metadata-1-0/\"><item id=\"0\" parentID=\"-1\" restricted=\"1\"><dc:title>{}</dc:title><upnp:class>{class}</upnp:class>{extra}<res protocolInfo=\"http-get:*:{}:*\">{}</res></item></DIDL-Lite>",
        xml::escape(title),
        xml::escape(mime),
        xml::escape(url)
    )
}

/// UPnP class → (HA media_class, media_content_type).
pub fn media_class(class: &str, container: bool) -> (&'static str, &'static str) {
    let c = class.to_ascii_lowercase();
    let m = |a, b| (a, b);
    if container {
        return if c.contains("musicalbum") {
            m("album", "album")
        } else if c.contains("musicartist") || c.contains("person") {
            m("artist", "artist")
        } else if c.contains("playlist") {
            m("playlist", "playlist")
        } else if c.contains("genre") {
            m("genre", "genre")
        } else {
            m("directory", "directory")
        };
    }
    if c.contains("musictrack") || c.contains("audioitem") {
        m("track", "music")
    } else if c.contains("audiobroadcast") {
        m("channel", "music")
    } else if c.contains("movie") {
        m("movie", "video")
    } else if c.contains("videobroadcast") {
        m("channel", "video")
    } else if c.contains("videoitem") {
        m("video", "video")
    } else if c.contains("imageitem") || c.contains("photo") {
        m("image", "image")
    } else {
        m("url", "url")
    }
}

/// `H:MM:SS[.fff]` → seconds.
pub fn parse_hms(s: &str) -> Option<f64> {
    let s = s.trim();
    if s.is_empty() || s.eq_ignore_ascii_case("NOT_IMPLEMENTED") {
        return None;
    }
    let mut total = 0.0;
    for p in s.split(':') {
        total = total * 60.0 + p.parse::<f64>().ok()?;
    }
    Some(total)
}

/// Seconds → `H:MM:SS`.
pub fn fmt_hms(secs: f64) -> String {
    let s = secs.max(0.0).round() as u64;
    format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_browse_result() {
        let objs = parse(include_str!("fixtures/didl_browse.xml")).unwrap();
        assert_eq!(objs.len(), 3);
        let c = &objs[0];
        assert!(c.is_container);
        assert_eq!((c.id.as_str(), c.title.as_str(), c.child_count), ("1$4", "Albums", Some(12)));
        assert_eq!(media_class(&c.class, true), ("directory", "directory"));
        let t = &objs[1];
        assert_eq!(t.title, "So What");
        assert_eq!(t.artist.as_deref(), Some("Miles Davis"));
        assert_eq!(t.album.as_deref(), Some("Kind of Blue"));
        assert_eq!(t.album_art.as_deref(), Some("http://192.168.1.10:8200/AlbumArt/12-34.jpg"));
        assert_eq!(t.url(), Some("http://192.168.1.10:8200/MediaItems/34.flac"));
        assert_eq!(t.mime().as_deref(), Some("audio/x-flac"));
        assert_eq!(t.resources[0].duration.as_deref(), Some("0:09:22.000"));
        assert_eq!(media_class(&t.class, false), ("track", "music"));
        assert_eq!(media_class(&objs[2].class, false), ("movie", "video"));
        assert!(parse("").unwrap().is_empty());
        assert!(parse("NOT_IMPLEMENTED").unwrap().is_empty());
    }

    #[test]
    fn builds_metadata_and_times() {
        let m = metadata("A & B", "http://h/a.mp3?x=1&y=2", "audio/mpeg", Some("Me"), None);
        let o = parse(&m).unwrap();
        assert_eq!(o[0].title, "A & B");
        assert_eq!(o[0].url(), Some("http://h/a.mp3?x=1&y=2"));
        assert_eq!(o[0].mime().as_deref(), Some("audio/mpeg"));
        assert_eq!(o[0].artist.as_deref(), Some("Me"));
        assert!(metadata("v", "u", "video/mp4", None, None).contains("object.item.videoItem"));
        assert_eq!(parse_hms("1:02:03"), Some(3723.0));
        assert_eq!(parse_hms("0:00:01.500"), Some(1.5));
        assert_eq!(parse_hms("NOT_IMPLEMENTED"), None);
        assert_eq!(fmt_hms(3723.4), "1:02:03");
    }
}
