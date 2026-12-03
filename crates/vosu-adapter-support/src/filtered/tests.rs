use super::*;
use serde_json::json;

#[test]
fn filter_parser_preserves_coercion_and_bounds() {
    let parsed =
        parse_filters(r#"[null,false,12,"x",{"field":[],"keys":["a"]},{"field":true,"keys":[]}]"#)
            .unwrap();
    assert_eq!(
        parsed,
        vec![
            Filter::Field("x".into()),
            Filter::Nested {
                field: "".into(),
                keys: vec![Filter::Field("a".into())]
            },
            Filter::Nested {
                field: "true".into(),
                keys: vec![]
            }
        ]
    );
    assert!(parse_filters(&serde_json::to_string(&vec!["x"; 257]).unwrap()).is_none());
    let mut nested = serde_json::json!("x");
    for _ in 0..9 {
        nested = serde_json::json!({"field":"x","keys":[nested]});
    }
    assert!(parse_filters(&serde_json::to_string(&vec![nested]).unwrap()).is_none());
}

#[test]
fn repeated_overlapping_filters_preserve_last_write_and_null_absence() {
    let value = json!({"play": {"score": 12, "accuracy": 0.9}, "null": null});
    let mut document = SharedDocument::new(value);
    let filters = vec![
        Filter::Field("play".into()),
        Filter::Nested {
            field: "play".into(),
            keys: vec![Filter::Field("score".into())],
        },
        Filter::Field("missing".into()),
        Filter::Nested {
            field: "null".into(),
            keys: vec![],
        },
        Filter::Field("null".into()),
    ];
    for _ in 0..3 {
        assert_eq!(
            document.encode(&filters).unwrap().as_ref(),
            br#"{"play":{"score":12},"null":null}"#
        );
    }
}

#[test]
fn unicode_indexing_and_index_key_order_match_javascript() {
    let mut document = SharedDocument::new(json!({"text": "a🎵é"}));
    let filters = vec![Filter::Nested {
        field: "text".into(),
        keys: vec![
            Filter::Field("length".into()),
            Filter::Field("2".into()),
            Filter::Field("0".into()),
            Filter::Field("1".into()),
            Filter::Field("3".into()),
            Filter::Field("4".into()),
        ],
    }];
    assert_eq!(
        document.encode(&filters).unwrap().as_ref(),
        r#"{"text":{"0":"a","1":"\ud83c","2":"\udfb5","3":"é","length":4}}"#.as_bytes()
    );
}

#[test]
fn direct_dto_numbers_match_filtered_serialization() {
    #[derive(Serialize)]
    struct Numbers {
        values: Vec<f64>,
    }
    let values = crate::wire_fixtures::NUMBERS.to_vec();
    let expected = crate::json::encode(
        &Numbers {
            values: values.clone(),
        },
        0,
    )
    .unwrap();
    let mut document = SharedDocument::new(Numbers { values });
    assert_eq!(
        document
            .encode(&[Filter::Field("values".into())])
            .unwrap()
            .as_ref(),
        expected
    );
}

#[test]
fn direct_project_matches_shared_document_on_edge_cases() {
    #[derive(Serialize)]
    struct Sample {
        null_val: Option<i64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        opt_absent: Option<i64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        opt_nullable: Option<Option<i64>>,
        nan_val: f64,
        text: String,
        nums: Vec<f64>,
    }

    crate::impl_project_struct!(Sample, |s| {
        "null_val" => s.null_val,
        opt "opt_absent" => s.opt_absent,
        opt "opt_nullable" => s.opt_nullable,
        "nan_val" => s.nan_val,
        "text" => s.text,
        "nums" => s.nums,
    });

    let doc = Sample {
        null_val: None,
        opt_absent: None,
        opt_nullable: Some(None),
        nan_val: f64::NAN,
        text: "a🎵é\"\\\n".into(),
        nums: vec![0.0, -0.0, 1.25, f64::INFINITY, -42.0],
    };
    let filter_sets = vec![
        vec![
            Filter::Field("null_val".into()),
            Filter::Nested {
                field: "null_val".into(),
                keys: vec![],
            },
            Filter::Field("opt_absent".into()),
            Filter::Field("opt_nullable".into()),
            Filter::Nested {
                field: "opt_nullable".into(),
                keys: vec![],
            },
        ],
        vec![
            Filter::Nested {
                field: "null_val".into(),
                keys: vec![],
            },
            Filter::Field("null_val".into()),
            Filter::Nested {
                field: "nan_val".into(),
                keys: vec![Filter::Field("x".into())],
            },
            Filter::Field("nan_val".into()),
        ],
        vec![Filter::Nested {
            field: "nan_val".into(),
            keys: vec![Filter::Field("x".into())],
        }],
        vec![Filter::Nested {
            field: "text".into(),
            keys: vec![
                Filter::Field("length".into()),
                Filter::Field("2".into()),
                Filter::Field("0".into()),
                Filter::Field("1".into()),
                Filter::Field("3".into()),
                Filter::Field("5".into()),
                Filter::Field("99".into()),
            ],
        }],
        vec![
            Filter::Nested {
                field: "nums".into(),
                keys: vec![
                    Filter::Field("length".into()),
                    Filter::Field("3".into()),
                    Filter::Field("1".into()),
                    Filter::Field("0".into()),
                ],
            },
            Filter::Field("nums".into()),
        ],
        vec![
            Filter::Field("nums".into()),
            Filter::Nested {
                field: "nums".into(),
                keys: vec![Filter::Field("2".into())],
            },
        ],
    ];
    for filters in &filter_sets {
        let expected = SharedDocument::new(&doc).encode(filters).unwrap();
        let actual = project_to_bytes(&doc, filters).unwrap();
        assert_eq!(actual, expected, "filters={filters:?}");
    }
}
