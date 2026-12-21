//! Text columns of one datatype get typed suggestions beside their text.

mod support;

use {
    oxrdf::{Dataset, Literal, NamedNode, NamedNodeRef, TermRef},
    oxrdfio::{RdfFormat, RdfParser},
    std::collections::HashMap,
    triplify::{
        Triplify,
        checksum::ChecksumMode,
        vocab::{raw, rdfs, xsd},
        writer::Output,
    },
};

async fn capture(csv: &str) -> Dataset {
    let input = tempfile::tempdir().unwrap();
    support::write(input.path().join("t.csv"), csv).await;
    let out = tempfile::tempdir().unwrap();
    let file = out.path().join("raw.nq");
    Triplify::new(
        vec![input.path().to_owned()],
        Output::file(file.clone(), false)
            .unwrap()
            .with_checksum(ChecksumMode::None),
    )
    .run()
    .await
    .unwrap();
    RdfParser::from_format(RdfFormat::NQuads)
        .for_slice(&support::read(&file).await)
        .collect::<Result<_, _>>()
        .unwrap()
}

fn column(ds: &Dataset, label: &str) -> NamedNode {
    ds.iter()
        .find(|q| {
            q.predicate == rdfs::LABEL &&
                q.object ==
                    Literal::new_simple_literal(label).as_ref().into()
        })
        .and_then(|q| {
            match q.subject {
                oxrdf::NamedOrBlankNodeRef::NamedNode(n) => {
                    Some(n.into_owned())
                },
                _ => None,
            }
        })
        .unwrap()
}

fn suggested(ds: &Dataset, label: &str) -> Option<NamedNodeRef<'static>> {
    let col = column(ds, label);
    let dt = ds.iter().find(|q| {
        q.subject == col.as_ref().into() &&
            q.predicate == raw::SUGGESTED_DATATYPE
    })?;
    [
        xsd::INTEGER,
        xsd::DECIMAL,
        xsd::DOUBLE,
        xsd::DATE,
        xsd::TIME,
        xsd::DATE_TIME,
        xsd::BOOLEAN,
    ]
    .into_iter()
    .find(|d| dt.object == (*d).into())
}

#[tokio::test]
async fn each_column_gets_its_most_specific_shared_datatype() {
    let ds = capture(
        "id,code,amount,ratio,day,at,clock,note\n1,00123,10,1E2,2026-12-07,\
         2026-12-07 \
         09:30:00,09:30:00,x\n2,00456,10.50,2.5,2026-12-08,2026-12-08T10:00:\
         00Z,10:00:00,1\n",
    )
    .await;
    assert_eq!(suggested(&ds, "id"), Some(xsd::INTEGER));
    assert_eq!(
        suggested(&ds, "code"),
        None,
        "leading zeros are identifiers"
    );
    assert_eq!(suggested(&ds, "amount"), Some(xsd::DECIMAL));
    assert_eq!(suggested(&ds, "ratio"), Some(xsd::DOUBLE));
    assert_eq!(suggested(&ds, "day"), Some(xsd::DATE));
    assert_eq!(suggested(&ds, "at"), Some(xsd::DATE_TIME));
    assert_eq!(suggested(&ds, "clock"), Some(xsd::TIME));
    assert_eq!(suggested(&ds, "note"), None);

    // The space-separated timestamp is suggested in xsd:dateTime form, and
    // its captured text is unchanged.
    let at = ds
        .iter()
        .find(|q| {
            q.predicate == raw::LITERAL_VALUE &&
                q.object ==
                    Literal::new_simple_literal("2026-12-07 09:30:00")
                        .as_ref()
                        .into()
        })
        .unwrap()
        .subject;
    let s = ds
        .iter()
        .find(|q| q.subject == at && q.predicate == raw::SUGGESTED_VALUE)
        .unwrap();
    let TermRef::Literal(l) = s.object else {
        panic!()
    };
    assert_eq!(
        (l.value(), l.datatype()),
        ("2026-12-07T09:30:00", xsd::DATE_TIME)
    );
}

/// More values than a column keeps in memory, with gaps between the rows.
#[tokio::test]
async fn a_long_column_gets_every_suggestion() {
    const ROWS: usize = 12_000;
    let mut csv = String::from("id,at,active\n");
    for r in 0..ROWS {
        let active = match r % 3 {
            0 => "Y",
            1 => "N",
            _ => "",
        };
        csv += &format!(
            "+{r},2026-12-07 09:{:02}:{:02},{active}\n",
            r / 60 % 60,
            r % 60
        );
    }
    let ds = capture(&csv).await;
    let (mut texts, mut suggestions) = (HashMap::new(), HashMap::new());
    for q in &ds {
        let TermRef::Literal(l) = q.object else {
            continue
        };
        if q.predicate == raw::LITERAL_VALUE {
            texts.insert(q.subject, l.value());
        } else if q.predicate == raw::SUGGESTED_VALUE {
            suggestions.insert(q.subject, l);
        }
    }
    assert_eq!(texts.len(), 2 * ROWS + ROWS / 3 * 2);
    assert_eq!(suggestions.len(), texts.len());
    for (value, text) in texts {
        let (lexical, datatype) = match text {
            "Y" => ("true".to_owned(), xsd::BOOLEAN),
            "N" => ("false".to_owned(), xsd::BOOLEAN),
            t if t.starts_with('+') => (t[1..].to_owned(), xsd::INTEGER),
            t => (t.replace(' ', "T"), xsd::DATE_TIME),
        };
        let suggested = suggestions[&value];
        assert_eq!(
            (suggested.value(), suggested.datatype()),
            (lexical.as_str(), datatype)
        );
    }
}
