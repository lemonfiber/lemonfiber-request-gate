const LOCK: &str = include_str!("../Cargo.lock");

const LUNARLIGHT: &str = "git+https://github.com/nightworksio/lunarlight";

const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

const OTHER_COMMIT: &str = "89abcdef0123456789abcdef0123456789abcdef";

fn is_commit(said: &str) -> bool {
    said.len() == 40
        && said
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn pinned(lock: &str) -> Result<Option<String>, String> {
    let mut commit: Option<String> = None;
    for source in lock
        .lines()
        .filter_map(|line| line.strip_prefix("source = \""))
        .filter_map(|source| source.strip_suffix('"'))
        .filter(|source| source.starts_with(LUNARLIGHT))
    {
        let (asked, resolved) = source.split_once('#').unwrap_or((source, ""));
        let rev = asked.split_once("?rev=").map_or("", |(_, rev)| rev);
        if !is_commit(rev) || rev != resolved {
            return Err(format!(
                "{source} is not pinned by a full commit: name one with `rev` and nothing else"
            ));
        }
        if commit.as_deref().is_some_and(|held| held != rev) {
            return Err(format!(
                "Lunarlight is taken at two commits, {} and {rev}: take every crate at one",
                commit.unwrap_or_default()
            ));
        }
        commit = Some(rev.to_owned());
    }
    Ok(commit)
}

fn locked(sources: &[String]) -> String {
    sources
        .iter()
        .enumerate()
        .map(|(at, source)| {
            format!("[[package]]\nname = \"lunarlight-{at}\"\nversion = \"0.0.0\"\nsource = \"{source}\"\n")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn lunarlight_is_taken_at_one_full_commit_and_by_nothing_else() {
    let at = |rev: &str, resolved: &str| format!("{LUNARLIGHT}?rev={rev}#{resolved}");
    let one = at(COMMIT, COMMIT);
    assert_eq!(
        pinned(&locked(&[one.clone(), one.clone()])),
        Ok(Some(COMMIT.to_owned()))
    );
    assert_eq!(
        pinned(
            "[[package]]\nname = \"serde\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n"
        ),
        Ok(None)
    );
    for refused in [
        format!("{LUNARLIGHT}?branch=main#{COMMIT}"),
        format!("{LUNARLIGHT}?tag=v0.1.0#{COMMIT}"),
        format!("{LUNARLIGHT}#{COMMIT}"),
        at("0123456", COMMIT),
        at(&COMMIT.to_uppercase(), COMMIT),
        at(COMMIT, OTHER_COMMIT),
    ] {
        assert!(
            pinned(&locked(std::slice::from_ref(&refused)))
                .is_err_and(|said| said.contains(&refused))
        );
    }
    let two = pinned(&locked(&[one, at(OTHER_COMMIT, OTHER_COMMIT)]));
    assert!(two.is_err_and(|said| said.contains(COMMIT) && said.contains(OTHER_COMMIT)));
}

#[test]
fn this_service_takes_lunarlight_at_one_full_commit_or_not_at_all() {
    assert!(LOCK.contains("name = \"lemonfiber-request-gate\""));
    assert_eq!(pinned(LOCK).err(), None);
}
