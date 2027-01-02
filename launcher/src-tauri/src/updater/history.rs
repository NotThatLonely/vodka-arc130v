//! Release selection is repeated at install time. The UI supplies a tag, never URLs.
use super::*;
use serde::de::DeserializeOwned;

// v0.4.15 introduced the shared launcher/core build stamp.
const FIRST_PAIRED_BUILD: &str = "0.4.15";

/// A release tag of this fork: the upstream version it is based on, then its own number.
pub(super) fn stable(tag: &str) -> Option<SemVer> {
    let version = parse_semver(tag)?;
    let build: u32 = version.pre.strip_prefix("arc-b580.")?.parse().ok()?;
    (tag == format!("v{}.{}.{}-arc-b580.{build}", version.major, version.minor, version.patch)).then_some(version)
}

fn rollback_version(tag: &str) -> Result<SemVer> {
    let version = stable(tag).context("Choose a release tag such as v0.9.4-arc-b580.5")?;
    ensure!(
        version >= parse_semver(FIRST_PAIRED_BUILD).unwrap()
            && version < parse_semver(CURRENT_RELEASE).context("Invalid launcher version")?,
        "Choose an older VODKA release from v{FIRST_PAIRED_BUILD} onward"
    );
    Ok(version)
}

pub(super) fn response_text(response: reqwest::blocking::Response, limit: u64) -> Result<String> {
    ensure!(allowed_response_url(response.url()), "Unexpected release host");
    let mut text = String::new();
    response.take(limit + 1).read_to_string(&mut text)?;
    ensure!(
        text.len() as u64 <= limit,
        "Release response exceeds size limit"
    );
    Ok(text)
}

fn fetch<T: DeserializeOwned>(suffix: &str) -> Result<T> {
    let response = http_client(Duration::from_secs(20))?
        .get(format!("{API}{suffix}"))
        .header("Accept", "application/json")
        .send()
        .with_context(|| format!("Checking {HOST} for releases"))?;
    ensure!(
        response.status().is_success(),
        "{HOST} returned HTTP {}",
        response.status()
    );
    serde_json::from_str(&response_text(response, 8 * 1024 * 1024)?)
        .with_context(|| format!("Parsing {HOST} release metadata"))
}

fn info(release: Release, requested: Option<&str>) -> Result<UpdateInfo> {
    let tag = release.tag_name.as_str();
    ensure!(
        !release.draft && !release.prerelease && stable(tag).is_some(),
        "Expected a stable release"
    );
    if let Some(expected) = requested {
        ensure!(
            tag == expected,
            "Requested {expected}, but {HOST} returned {tag}"
        );
    }
    let release_url = format!("{PAGE}/tag/{tag}");
    ensure!(release.html_url == release_url, "Unexpected release page");
    let asset = |name: &str| -> Result<&Asset> {
        let mut matches = release
            .assets
            .iter()
            .filter(|a| a.name.eq_ignore_ascii_case(name));
        let file = matches
            .next()
            .with_context(|| format!("{tag} is missing {name}"))?;
        ensure!(
            matches.next().is_none() && file.name == name,
            "Ambiguous release asset {name}"
        );
        ensure!(
            file.browser_download_url == format!("{PAGE}/download/{tag}/{name}"),
            "Unexpected {name} URL for {tag}"
        );
        Ok(file)
    };
    let zip = asset(ASSET_NAME)?;
    let sums = asset(CHECKSUMS_NAME)?;
    ensure!(
        (1..=MAX_RELEASE_ZIP).contains(&zip.size) && (1..=65536).contains(&sums.size),
        "Invalid release asset size"
    );
    let latest_version = tag[1..].to_owned();
    Ok(UpdateInfo {
        current_version: CURRENT_RELEASE.to_owned(),
        update_available: is_newer(CURRENT_RELEASE, &latest_version),
        latest_version,
        release_name: release
            .name
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| tag.to_owned()),
        release_url,
        notes: release.body.unwrap_or_default(),
        asset_url: Some(zip.browser_download_url.clone()),
        asset_size: Some(zip.size),
        checksums_url: Some(sums.browser_download_url.clone()),
        source: HOST.to_owned(),
    })
}

pub(super) fn release(tag: Option<&str>) -> Result<UpdateInfo> {
    let suffix = match tag {
        Some(tag) => {
            ensure!(stable(tag).is_some(), "Invalid release tag");
            format!("/tags/{tag}")
        }
        None => "/latest".to_owned(),
    };
    info(fetch(&suffix)?, tag)
}

pub(super) fn rollback(tag: &str) -> Result<UpdateInfo> {
    rollback_version(tag)?;
    release(Some(tag)).with_context(|| format!("Could not verify {tag}"))
}

fn eligible(releases: Vec<Release>) -> Vec<UpdateInfo> {
    let mut versions = std::collections::BTreeMap::new();
    for release in releases {
        if let Ok(version) = rollback_version(&release.tag_name)
            && let Ok(info) = info(release, None)
        {
            versions.entry(version).or_insert(info);
        }
    }
    versions.into_values().rev().collect()
}

pub fn previous_releases() -> Result<Vec<UpdateInfo>> {
    Ok(eligible(fetch("?limit=100")?))
}

// The checksum authenticates the ZIP against the release metadata. Check the
// actual payload as well to catch mislabelled or mixed release artifacts.
pub(super) fn build_stamp(exe: &[u8]) -> Result<&[u8]> {
    ensure!(exe.starts_with(b"MZ"), "Not a VODKA executable");
    let mut stamp = None;
    for (offset, _) in exe.iter().enumerate().filter(|(_, b)| **b == b'V') {
        let Some(id) = exe[offset..]
            .strip_prefix(b"VODKA-BUILD-ID:")
            .and_then(|tail| tail.get(..28))
        else {
            continue;
        };
        if id[..12].iter().all(u8::is_ascii_hexdigit)
            && id[12] == b'-'
            && id[13..27].iter().all(u8::is_ascii_digit)
            && id[27] == b';'
        {
            ensure!(
                stamp.is_none_or(|prev| prev == id),
                "Conflicting VODKA build IDs"
            );
            stamp = Some(id);
        }
    }
    stamp.context("Missing VODKA build ID")
}

// A suffix alone does not prove this is a self-update artifact. The runner
// also carries a build ID, so require the launcher's config filename as well.
pub(super) fn launcher_backup(bytes: &[u8]) -> bool {
    const CONFIG: &[u8] = b"launcher-config.json";
    build_stamp(bytes).is_ok() && bytes.windows(CONFIG.len()).any(|word| word == CONFIG)
}

pub(super) fn verify_pair(tag: &str, core: &[u8], launcher: &[u8]) -> Result<()> {
    let version = rollback_version(tag)?;
    ensure!(
        build_stamp(core)? == build_stamp(launcher)?,
        "Launcher and runner builds do not match"
    );
    // Tauri writes both file and product versions in VS_FIXEDFILEINFO.
    // Include its resource key and padding to avoid matching a stray DWORD.
    let ms =
        u32::from(u16::try_from(version.major)?) << 16 | u32::from(u16::try_from(version.minor)?);
    let ls = u32::from(u16::try_from(version.patch)?) << 16;
    let fixed: Vec<u8> = [0xfeef04bd, 0x10000, ms, ls, ms, ls]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    let key = b"V\0S\0_\0V\0E\0R\0S\0I\0O\0N\0_\0I\0N\0F\0O\0\0\0\0\0";
    ensure!(
        launcher.iter().enumerate().any(|(i, byte)| *byte == 0xbd
            && launcher[..i].ends_with(key)
            && launcher[i..].starts_with(&fixed)),
        "Downloaded launcher does not report version {tag}"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(tag: &str) -> Release {
        Release {
            tag_name: tag.into(),
            name: None,
            body: None,
            html_url: format!("{}/tag/{tag}", PAGE),
            draft: false,
            prerelease: false,
            assets: [ASSET_NAME, CHECKSUMS_NAME]
                .map(|name| Asset {
                    name: name.into(),
                    size: 42,
                    browser_download_url: format!("{}/download/{tag}/{name}", PAGE),
                })
                .into(),
        }
    }

    #[test]
    fn accepts_only_canonical_paired_older_versions() {
        for tag in [
            "0.5.0-arc-b580.1",
            "v0.5-arc-b580.1",
            "v00.5.0-arc-b580.1",
            "V0.5.0-arc-b580.1",
            "v0.5.0-arc-b580.1 ",
            "v0.5.0-arc-b580.1/../",
            "v0.5.0-arc-b580.1+local",
            "v0.5.0",
            "v0.5.1-beta",
            "v0.4.14-arc-b580.1",
            "v999.0.0-arc-b580.1",
            &format!("v{CURRENT_RELEASE}"),
        ] {
            assert!(rollback_version(tag).is_err(), "{tag}");
        }
        assert!(rollback_version("v0.8.1-arc-b580.1").is_ok());
    }

    #[test]
    fn this_build_is_newer_than_older_arc_releases_and_older_than_the_next() {
        assert!(stable(&format!("v{CURRENT_RELEASE}")).is_some());
        assert!(!is_newer(CURRENT_RELEASE, CURRENT_RELEASE));
        assert!(!is_newer(CURRENT_RELEASE, "0.8.1-arc-b580.9"));
        assert!(is_newer(CURRENT_RELEASE, &format!("{CURRENT_VERSION}-arc-b580.10")));
        assert!(is_newer("0.9.4-arc-b580.5", "0.9.4-arc-b580.10"));
    }

    #[test]
    fn history_excludes_incomplete_drafts_and_duplicates_and_sorts_numerically() {
        let mut input: Vec<_> = [
            "v0.5.0-arc-b580.2", "v0.5.0-arc-b580.10", "v0.5.0-arc-b580.2", "v0.4.10-arc-b580.1", "v0.5.1-arc-b580.1",
            "v0.5.2-arc-b580.1", "v0.5.3-arc-b580.1", "v0.5.4-arc-b580.1", "v0.5.5",
        ]
        .map(fixture)
        .into();
        input[4].draft = true;
        input[5].prerelease = true;
        input[6].assets.pop();
        input[7].assets.remove(0);
        assert_eq!(
            eligible(input)
                .into_iter()
                .map(|i| i.latest_version)
                .collect::<Vec<_>>(),
            ["0.5.0-arc-b580.10", "0.5.0-arc-b580.2"]
        );
    }

    #[test]
    fn release_must_match_requested_tag_and_all_urls() {
        let tag = "v0.5.0-arc-b580.1";
        assert!(info(fixture(tag), Some(tag)).is_ok());
        assert!(info(fixture(tag), Some("v0.5.0-arc-b580.2")).is_err());
        let mut bad = fixture(tag);
        bad.assets[1].browser_download_url =
            format!("https://git.gtahub.st/skuza/vodka/releases/download/{tag}/{CHECKSUMS_NAME}");
        assert!(info(bad, Some(tag)).is_err());
        let mut dup = fixture(tag);
        dup.assets.push(fixture(tag).assets.remove(0));
        assert!(info(dup, Some(tag)).is_err());
    }

    #[test]
    fn launcher_must_match_tag_and_core_stamp() {
        let core = b"MZ...VODKA-BUILD-ID:123456789abc-20261212000000;";
        let mut exe = core.to_vec();
        for c in "VS_VERSION_INFO\0\0".encode_utf16() {
            exe.extend(c.to_le_bytes());
        }
        for word in [0xfeef04bdu32, 0x10000, 5, 0, 5, 0] {
            exe.extend(word.to_le_bytes());
        }
        verify_pair("v0.5.0-arc-b580.1", core, &exe).unwrap();
        assert!(verify_pair("v0.5.1-arc-b580.1", core, &exe).is_err());
        exe[20] = b'f';
        assert!(verify_pair("v0.5.0-arc-b580.1", core, &exe).is_err());
        assert!(build_stamp(b"MZ...VODKA-BUILD-ID:dev;").is_err());
    }

    #[test]
    fn missing_or_null_title_and_notes_use_the_release_tag() {
        for nullable in [false, true] {
            let mut json = serde_json::json!({
                "tag_name":"v0.5.0-arc-b580.1", "draft":false, "prerelease":false,
                "html_url":format!("{PAGE}/tag/v0.5.0-arc-b580.1")
            });
            if nullable {
                json["name"] = serde_json::Value::Null;
                json["body"] = serde_json::Value::Null;
            }
            let mut release: Release = serde_json::from_value(json).unwrap();
            release.assets = fixture("v0.5.0-arc-b580.1").assets;
            let result = info(release, None).unwrap();
            assert_eq!(result.release_name, "v0.5.0-arc-b580.1");
            assert_eq!(result.notes, "");
        }
    }

    #[test]
    #[ignore = "Live read-only request to the release host"]
    fn published_history_is_usable() {
        let history = previous_releases().unwrap();
        let first = history.first().expect("no eligible versions");
        let tag = format!("v{}", first.latest_version);
        let exact = release(Some(&tag)).unwrap();
        assert_eq!(first.asset_url, exact.asset_url);
        assert_eq!(first.checksums_url, exact.checksums_url);
        assert_eq!(first.asset_size, exact.asset_size);
        println!("{} releases through {tag}", history.len());
    }
}
