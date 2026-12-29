//! Compares the JSON of the desktop interface with the contract with the window,
//! `apps/desktop/src/lib/api/types.ts`.

#[path = "../common/mod.rs"]
mod common;
#[path = "../common/desktop.rs"]
mod support;
mod typescript;

use std::{collections::BTreeSet, fmt::Debug, sync::Arc};

use babydeer_app::{
    Kind,
    contents::SearchRequest,
    desktop::{Desktop, FormatView, Intent, JobEvent, JobRequest, OpenRequest, Places},
    jobs::{Algorithm, Answer},
    settings::Settings,
    setup::PretendedSystem,
};
use babydeer_core::{charset::CodePage, testing::TestBox};
use babydeer_platform::{Association, Group, MenuAction, SystemChange, SystemState};
use common::{Place, options};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use support::{desktop, from_window, run};
use typescript::Declarations;

const TYPES: &str = include_str!("../../../../apps/desktop/src/lib/api/types.ts");

/// Calls of the contract that only the program with the windows can answer.
const OF_THE_WINDOW: [&str; 19] = [
    "licences",
    "thumbnail",
    "dragOut",
    "chooseFiles",
    "chooseFolder",
    "chooseSave",
    "reveal",
    "composeMail",
    "openUrl",
    "copyText",
    "copiedFiles",
    "setTitle",
    "setHeight",
    "newWindow",
    "closeWindow",
    "onDrop",
    "onClose",
    "onIntent",
    "onEntryChanged",
];

/// Passwords do not go back to the window.
fn without_passwords(mut value: Value) -> Value {
    match &mut value {
        Value::Object(fields) => {
            for (name, field) in fields {
                *field = match name.as_str() {
                    "password" if field.is_string() => Value::Null,
                    _ => without_passwords(field.take()),
                };
            }
        }
        Value::Array(values) => {
            for one in values {
                *one = without_passwords(one.take());
            }
        }
        _ => {}
    }
    value
}

#[test]
fn everything_the_window_sends_is_understood() {
    let contract = Declarations::read(TYPES);
    fn comes_back<T: DeserializeOwned + Serialize>(contract: &Declarations, name: &str) {
        let samples = contract.samples(name);
        assert!(!samples.is_empty());
        for sample in samples {
            let read: T = from_window(sample.clone());
            let back = serde_json::to_value(&read).unwrap();
            assert_eq!(back, without_passwords(sample), "{name}");
        }
    }
    comes_back::<OpenRequest>(&contract, "OpenRequest");
    comes_back::<JobRequest>(&contract, "JobRequest");
    comes_back::<Intent>(&contract, "Intent");
    comes_back::<Settings>(&contract, "Settings");
    comes_back::<SystemChange>(&contract, "SystemChange");
    comes_back::<SearchRequest>(&contract, "SearchRequest");
    let answers = contract.samples("Answer").into_iter();
    let answers: BTreeSet<_> = answers
        .map(|a| format!("{:?}", from_window::<Answer>(a)))
        .collect();
    // The password is saved or not, there are three ways out of a conflict, and one can
    // omit suspicious files, restrict execution, extract, skip the archive or stop.
    assert_eq!(answers.len(), 2 + 3 + 3 + 2, "{answers:?}");
}

#[test]
fn lists_are_the_same_on_both_sides() {
    let contract = Declarations::read(TYPES);
    let names = |values: &dyn Debug, all: Value| {
        let all = serde_json::from_value::<Vec<String>>(all);
        all.unwrap_or_else(|e| panic!("{e}: {values:?}"))
    };
    let kinds = names(&Kind::ALL, json!(Kind::ALL));
    assert_eq!(contract.list("KINDS"), kinds);
    let sorted = |mut list: Vec<String>| {
        list.sort();
        list
    };
    let algorithms = names(&Algorithm::ALL, json!(Algorithm::ALL));
    assert_eq!(
        sorted(contract.list("ALGORITHMS").to_vec()),
        sorted(algorithms)
    );
    let items = contract.samples("MenuItem");
    let known: BTreeSet<_> = items
        .iter()
        .map(|item| item["id"].as_str().unwrap())
        .collect();
    let ours = MenuAction::ALL.map(MenuAction::id);
    assert_eq!(known, BTreeSet::from(ours));
}

/// The interface is also shown without the application, for pictures and tests. It takes
/// the formats from this file then. To write it again:
///
/// ```text
/// BABYDEER_UPDATE_RESOURCES=1 cargo test -p babydeer-app --test contract made_up
/// ```
#[test]
fn the_made_up_computer_knows_the_real_formats() {
    let file = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../apps/desktop/src/lib/api/mock/formats.json"
    );
    let engine = babydeer_formats::engine();
    let mut formats: Vec<_> = engine.formats().map(FormatView::from).collect();
    for write in formats
        .iter_mut()
        .filter_map(|format| format.write.as_mut())
    {
        // That depends on how this build was made.
        write.self_extracting = false;
    }
    let real = json!({"formats": formats, "encodings": CodePage::selectable()});
    if std::env::var_os("BABYDEER_UPDATE_RESOURCES").is_some() {
        let text = serde_json::to_string_pretty(&real).unwrap() + "\n";
        std::fs::write(file, text).unwrap();
    }
    let text = std::fs::read_to_string(file).unwrap();
    let known: Value = serde_json::from_str(&text).unwrap();
    assert!(known == real, "{file} is out of date");
}

/// Checks results, and remembers for which calls.
struct Checker {
    contract: Declarations,
    checked: BTreeSet<String>,
}

impl Checker {
    fn result(&mut self, method: &str, value: impl Serialize) {
        let expected = self.contract.result_of(method);
        let value = serde_json::to_value(value).unwrap();
        if let Err(e) = self.contract.check_type(&expected, &value) {
            panic!("{method}: {e}\n{value:#}");
        }
        self.checked.insert(method.to_owned());
    }

    fn events(&mut self, events: &[JobEvent]) -> Vec<String> {
        let mut kinds = Vec::new();
        for event in events {
            let mut value = serde_json::to_value(event).unwrap();
            if let Some(result) = value.get_mut("result").and_then(Value::as_object_mut) {
                // The window does not know them yet.
                assert!(result.remove("warnings").is_some());
            }
            if let Err(e) = self.contract.check("JobEvent", &value) {
                panic!("{e}\n{value:#}");
            }
            let question = value.pointer("/question/kind").unwrap_or(&value["event"]);
            kinds.push(question.as_str().unwrap().to_owned());
        }
        self.checked.insert("start".to_owned());
        kinds
    }
}

fn system() -> PretendedSystem {
    PretendedSystem::new(SystemState {
        associations: vec![Association {
            id: "zip".into(),
            extensions: vec!["zip".into()],
            name: "ZIP".into(),
            group: Group::Essential,
            ours: false,
            current: Some("Files".into()),
        }],
        ..SystemState::default()
    })
}

fn open(desktop: &Desktop, path: &std::path::Path, password: Option<&str>) -> u64 {
    let request = json!({"path": path, "password": password, "encoding": null});
    desktop.open(&from_window(request)).unwrap().id
}

#[test]
fn everything_the_window_gets_is_in_the_contract() {
    let place = Place::with_all_formats();
    let app = place.app.clone().with_system(Arc::new(system()));
    let (desktop, _host) = desktop(&app);
    let mut checker = Checker {
        contract: Declarations::read(TYPES),
        checked: BTreeSet::new(),
    };

    // Start and settings
    let places = Places {
        downloads: Some(place.path("Downloads")),
        ..Places::default()
    };
    let intent = desktop.intent([place.path("a.zip").into()], &place.path(""));
    let startup = desktop.startup(places, intent);
    let ids: Vec<_> = startup.formats.iter().map(|f| f.id).collect();
    assert!(ids.contains(&"zip") && ids.contains(&"testbox"), "{ids:?}");
    checker.result("startup", &startup);
    let mut settings = startup.settings;
    settings.create.options.extra = [("dictionary".into(), "64m".into())].into();
    desktop.save_settings(&settings).unwrap();
    checker.result("saveSettings", ());
    checker.result("systemState", desktop.system_state().unwrap());
    let change = desktop.system_state().unwrap().recommended;
    checker.result("changeSystem", desktop.change_system(&change).unwrap());
    desktop.open_system_settings().unwrap();
    checker.result("openSystemSettings", ());
    let exported = place.path("settings.json");
    desktop.export_settings(&exported).unwrap();
    checker.result("exportSettings", ());
    checker.result("inspectArchive", ());
    checker.result("power", ());
    checker.result("checkUpdate", Some("1.2.3"));
    checker.result("checkUpdate", None::<String>);
    checker.result(
        "importSettings",
        desktop.import_settings(&exported).unwrap(),
    );
    desktop.add_password("Work", "secret").unwrap();
    checker.result("addPassword", ());
    let id = &desktop.passwords().unwrap()[0].id;
    desktop.rename_password(id, "Office").unwrap();
    checker.result("renamePassword", ());
    checker.result("passwords", desktop.passwords().unwrap());
    desktop.remove_password("Office").unwrap();
    checker.result("removePassword", ());

    // Archives
    let link = babydeer_core::EntryKind::Symlink {
        target: "readme.txt".into(),
    };
    let file = babydeer_core::EntryKind::File;
    let archive = place.write(
        "a.tbox",
        TestBox::build(&[
            ("folder/deeper/readme.txt", file.clone(), b"text".as_slice()),
            ("folder/photo.png", file.clone(), b"no picture"),
            ("folder/song.mp3", file.clone(), b"no music"),
            ("folder/film.mp4", file.clone(), b"no film"),
            ("folder/run.sh", file.clone(), b"echo"),
            ("folder/ticket.pdf.exe", file.clone(), b"program"),
            ("folder/data.bin", file, b"\0\x01\x02\xff"),
            ("folder/link", link, b""),
        ]),
    );
    let opened = desktop.open(&from_window(
        json!({"path": archive, "password": null, "encoding": null}),
    ));
    let opened = opened.unwrap();
    checker.result("open", &opened);
    let id = opened.id;
    checker.result("list", desktop.list(id, "folder").unwrap());
    checker.result("folders", desktop.folders(id, "folder").unwrap());
    let search = json!({"text": "o", "kind": null, "folder": ""});
    checker.result("search", desktop.search(id, &from_window(search)).unwrap());
    let mut previews = Vec::new();
    for entry in [
        "deeper/readme.txt",
        "photo.png",
        "song.mp3",
        "film.mp4",
        "data.bin",
        "deeper",
    ] {
        let preview = desktop.preview(id, &format!("folder/{entry}")).unwrap();
        checker.result("preview", &preview);
        previews.push(serde_json::to_value(preview).unwrap()["kind"].clone());
    }
    assert_eq!(
        previews,
        ["text", "image", "audio", "video", "none", "none"]
    );
    checker.result(
        "openEntry",
        desktop.open_entry(id, "folder/run.sh", false).unwrap(),
    );
    checker.result(
        "openEntry",
        desktop.open_entry(id, "folder/run.sh", true).unwrap(),
    );
    checker.result(
        "previewEncodings",
        desktop.preview_encodings(&archive).unwrap(),
    );

    // Files
    let files = [archive.clone(), place.path("")];
    checker.result("inspect", desktop.inspect(&files));
    let output = desktop.suggest_output(&files, "zip").unwrap();
    checker.result("suggestOutput", &output);
    checker.result("suggestDestination", desktop.suggest_destination(&archive));

    // Jobs
    let extract = |archive: &std::path::Path| {
        json!({
            "kind": "extract", "archives": [archive], "entries": null, "base": null,
            "destination": place.path("out"), "folder": "never", "conflicts": "ask",
            "password": null, "encoding": null, "openFolder": true, "trashArchive": false,
        })
    };
    let review = json!({"kind": "review", "action": "extract"});
    let (_, events) = run(&desktop, extract(&archive), std::slice::from_ref(&review));
    let kinds = checker.events(&events);
    assert!(kinds.iter().any(|kind| kind == "review"));
    assert_eq!(kinds.last().unwrap(), "finished");
    assert!(kinds.iter().any(|kind| kind == "progress"));
    let (_, events) = run(
        &desktop,
        extract(&archive),
        &[
            review,
            json!({"kind": "conflict", "action": "skip", "all": true}),
        ],
    );
    assert!(
        checker
            .events(&events)
            .iter()
            .any(|kind| kind == "conflict")
    );
    let locked = place.locked("locked.tbox", "secret", &[("x", "content")]);
    let (_, events) = run(
        &desktop,
        extract(&locked),
        &[json!({"kind": "password", "password": "secret", "save": false})],
    );
    assert!(
        checker
            .events(&events)
            .iter()
            .any(|kind| kind == "password")
    );
    let hash = json!({"kind": "hash", "files": [archive, "/missing"], "algorithms": ["md5"]});
    let (result, events) = run(&desktop, hash, &[]);
    checker.events(&events);
    assert_eq!(result.hashes.len(), 2);
    let create = json!({
        "kind": "create", "inputs": [archive], "output": null, "each": false,
        "options": options(), "password": null, "comment": null, "exclude": [],
        "selfExtracting": null, "conflicts": "rename",
    });
    let (result, events) = run(&desktop, create, &[]);
    checker.events(&events);
    assert_eq!(result.outputs.len(), 1);

    desktop.trash(&result.outputs).unwrap();
    checker.result("trash", ());
    checker.result("recent", desktop.recent());
    assert!(!desktop.recent().is_empty());
    desktop.clear_recent().unwrap();
    checker.result("clearRecent", ());
    desktop.close(id);
    checker.result("close", ());
    assert_ne!(open(&desktop, &archive, None), id);

    let mut others = checker.contract.methods();
    others.retain(|method| !checker.checked.contains(method));
    others.sort();
    let mut expected = OF_THE_WINDOW;
    expected.sort();
    assert_eq!(others, expected);
}
