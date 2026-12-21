use {super::*, std::path::Path};

fn detector() -> PersonalDataDetector {
    PersonalDataDetector::new(HostName::new("Ada-MacBook.local"))
}

fn kinds(found: PersonalData) -> Vec<PersonalDataKind> {
    found.kinds().collect()
}

#[test]
fn account_names_in_paths() {
    let d = detector();
    for path in ["/Users/ada/x.csv", "/home/ada/x.csv"] {
        assert_eq!(
            kinds(d.in_path(Path::new(path))),
            [PersonalDataKind::AccountName],
            "{path}"
        );
    }
    for path in [
        "/srv/data/x.csv",
        "/Users/Shared/x.csv",
        "/data/Users/ada/x.csv",
        "/Users",
    ] {
        assert!(d.in_path(Path::new(path)).is_empty(), "{path}");
    }
}

#[test]
fn account_names_in_text() {
    let d = detector();
    for text in [
        "file:///Users/ada/r.git",
        "/home/ada/r.git",
        "C:\\Users\\ada\\r",
        "file:///C:/Users/ada/r",
        "file:///Users/%61da/r.git",
    ] {
        assert!(
            kinds(d.in_text(text)).contains(&PersonalDataKind::AccountName),
            "{text}"
        );
    }
    assert!(d.in_text("/srv/git/r.git").is_empty());
}

#[test]
fn the_host_name_as_a_whole_segment_or_label() {
    let d = detector();
    assert_eq!(
        kinds(d.in_path(Path::new("/srv/ada-macbook/x.csv"))),
        [PersonalDataKind::HostName]
    );
    assert_eq!(kinds(d.in_text("ssh://ada-macbook.lan/r.git")), [
        PersonalDataKind::HostName
    ]);
    assert!(
        d.in_path(Path::new("/srv/ada-macbook-old/x.csv"))
            .is_empty()
    );
    assert!(
        PersonalDataDetector::new(HostName::new("localhost"))
            .in_text("/localhost/x")
            .is_empty()
    );
}

#[test]
fn e_mail_addresses() {
    let d = detector();
    assert_eq!(
        kinds(d.in_path(Path::new("/srv/ada@example.org/x.csv"))),
        [PersonalDataKind::EmailAddress]
    );
    assert_eq!(
        kinds(d.in_text("https://ada%40example.org@git.example.org/r")),
        [PersonalDataKind::Credential]
    );
    assert_eq!(
        kinds(d.in_text("ssh://ada@example.org@git.example.org/r")),
        [PersonalDataKind::EmailAddress]
    );
    for text in ["/srv/a@b/x", "/srv/@example.org/x", "/srv/a@example.1/x"] {
        assert!(d.in_text(text).is_empty(), "{text}");
    }
}

#[test]
fn credentials_in_urls() {
    let d = detector();
    for text in [
        "https://user:pw@git.example.org/r.git",
        "https://ghp_x@github.com/o/r",
        "https://git.example.org/r.git?private_token=x",
        "https://git.example.org/r.git?a=1&Token=x",
    ] {
        assert_eq!(
            kinds(d.in_text(text)),
            [PersonalDataKind::Credential],
            "{text}"
        );
    }
    assert!(d.in_text("https://github.com/o/r.git?ref=main").is_empty());
}

#[test]
fn kinds_are_described_without_values() {
    let found = detector().in_text("https://user:pw@ada-macbook/Users/ada");
    for kind in found.kinds() {
        let text = kind.to_string();
        assert!(
            !text.contains("ada") && !text.contains("pw"),
            "{text}"
        );
    }
}
