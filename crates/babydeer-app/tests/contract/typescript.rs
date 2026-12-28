//! Reads the types of `types.ts`, as far as that file uses the language, and compares
//! JSON with them.

use std::collections::{BTreeMap, HashMap};

use serde_json::{Map, Value, json};

/// A type, as it is written.
#[derive(Debug, Clone, PartialEq)]
pub enum Type {
    String,
    Number,
    Boolean,
    Null,
    /// `void` and functions, which have no JSON.
    Nothing,
    Literal(Value),
    Array(Box<Type>),
    Record(Box<Type>),
    Object(Vec<(String, Type)>),
    Union(Vec<Type>),
    Both(Vec<Type>),
    Named(String),
    /// `(typeof LIST)[number]`
    MemberOf(String),
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Word(String),
    Text(String),
    Number(f64),
    Sign(char),
}

/// Everything a file declares.
#[derive(Debug)]
pub struct Declarations {
    types: HashMap<String, Type>,
    lists: HashMap<String, Vec<String>>,
}

fn tokens(source: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut rest = source;
    while let Some(c) = rest.chars().next() {
        let word_end = |text: &str| {
            let is_end = |c: char| !c.is_alphanumeric() && c != '_' && c != '$';
            text.find(is_end).unwrap_or(text.len())
        };
        let len = match c {
            '/' if rest.starts_with("/*") => rest.find("*/").expect("the end of a comment") + 2,
            '/' if rest.starts_with("//") => rest.find('\n').unwrap_or(rest.len()),
            '"' => {
                let end = rest[1..].find('"').expect("the end of a text") + 1;
                tokens.push(Token::Text(rest[1..end].to_owned()));
                end + 1
            }
            c if c.is_ascii_digit() => {
                let end = rest
                    .find(|c: char| !c.is_ascii_digit())
                    .unwrap_or(rest.len());
                tokens.push(Token::Number(rest[..end].parse().unwrap()));
                end
            }
            c if c.is_alphabetic() || c == '_' || c == '$' => {
                let end = word_end(rest);
                tokens.push(Token::Word(rest[..end].to_owned()));
                end
            }
            c if c.is_whitespace() => c.len_utf8(),
            c => {
                tokens.push(Token::Sign(c));
                c.len_utf8()
            }
        };
        rest = &rest[len..];
    }
    tokens
}

struct Parser {
    tokens: Vec<Token>,
    at: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.at)
    }

    fn next(&mut self) -> Token {
        let token = self.peek().cloned().expect("more of the file");
        self.at += 1;
        token
    }

    fn is(&self, sign: char) -> bool {
        self.peek() == Some(&Token::Sign(sign))
    }

    fn take(&mut self, sign: char) -> bool {
        let found = self.is(sign);
        self.at += usize::from(found);
        found
    }

    fn expect(&mut self, sign: char) {
        let around = &self.tokens[self.at.saturating_sub(5)..(self.at + 3).min(self.tokens.len())];
        assert!(self.is(sign), "{sign:?} is missing near {around:?}");
        self.at += 1;
    }

    fn word(&mut self) -> String {
        match self.next() {
            Token::Word(word) => word,
            other => panic!("{other:?} instead of a name"),
        }
    }

    fn take_word(&mut self, word: &str) -> bool {
        let found = self.peek() == Some(&Token::Word(word.to_owned()));
        self.at += usize::from(found);
        found
    }

    /// Skip what is in parentheses.
    fn skip_parentheses(&mut self) {
        self.expect('(');
        let mut depth = 1;
        while depth > 0 {
            match self.next() {
                Token::Sign('(') => depth += 1,
                Token::Sign(')') => depth -= 1,
                _ => {}
            }
        }
    }

    fn any_type(&mut self) -> Type {
        self.take('|');
        let mut all = vec![self.intersection()];
        while self.take('|') {
            all.push(self.intersection());
        }
        if all.len() == 1 {
            all.remove(0)
        } else {
            Type::Union(all)
        }
    }

    fn intersection(&mut self) -> Type {
        let mut all = vec![self.with_brackets()];
        while self.take('&') {
            all.push(self.with_brackets());
        }
        if all.len() == 1 {
            all.remove(0)
        } else {
            Type::Both(all)
        }
    }

    fn with_brackets(&mut self) -> Type {
        let mut found = self.simple();
        while self.is('[') {
            self.expect('[');
            if self.take_word("number") {
                let Type::Named(list) = found else {
                    panic!("only lists have members");
                };
                found = Type::MemberOf(list);
            } else {
                found = Type::Array(Box::new(found));
            }
            self.expect(']');
        }
        found
    }

    fn is_function(&self) -> bool {
        let mut look = Parser {
            tokens: self.tokens.clone(),
            at: self.at,
        };
        look.skip_parentheses();
        look.is('=')
    }

    fn simple(&mut self) -> Type {
        match self.peek().expect("a type") {
            Token::Sign('(') if self.is_function() => {
                self.skip_parentheses();
                self.expect('=');
                self.expect('>');
                self.any_type();
                Type::Nothing
            }
            Token::Sign('(') => {
                self.expect('(');
                let found = if self.take_word("typeof") {
                    Type::Named(self.word())
                } else {
                    self.any_type()
                };
                self.expect(')');
                found
            }
            Token::Sign('{') => Type::Object(self.members()),
            _ => match self.next() {
                Token::Text(text) => Type::Literal(json!(text)),
                Token::Number(number) => Type::Literal(json!(number)),
                Token::Word(word) => self.named(&word),
                Token::Sign(sign) => panic!("{sign:?} instead of a type"),
            },
        }
    }

    fn named(&mut self, word: &str) -> Type {
        match word {
            "string" => Type::String,
            "number" => Type::Number,
            "boolean" => Type::Boolean,
            "null" => Type::Null,
            "void" => Type::Nothing,
            "true" => Type::Literal(json!(true)),
            "false" => Type::Literal(json!(false)),
            "Promise" => {
                self.expect('<');
                let inner = self.any_type();
                self.expect('>');
                inner
            }
            "Record" => {
                self.expect('<');
                assert_eq!(self.any_type(), Type::String);
                self.expect(',');
                let values = self.any_type();
                self.expect('>');
                Type::Record(Box::new(values))
            }
            name => Type::Named(name.to_owned()),
        }
    }

    /// Fields, and methods with the type of their result.
    fn members(&mut self) -> Vec<(String, Type)> {
        self.expect('{');
        let mut members = Vec::new();
        while !self.take('}') {
            let mut name = self.word();
            if name == "readonly" {
                name = self.word();
            }
            if self.is('(') {
                self.skip_parentheses();
            }
            self.expect(':');
            members.push((name, self.any_type()));
            if !self.take(';') {
                self.take(',');
            }
        }
        members
    }
}

impl Declarations {
    pub fn read(source: &str) -> Self {
        let mut parser = Parser {
            tokens: tokens(source),
            at: 0,
        };
        let mut found = Declarations {
            types: HashMap::new(),
            lists: HashMap::new(),
        };
        while parser.peek().is_some() {
            assert!(parser.take_word("export"), "everything is exported");
            let what = parser.word();
            let name = parser.word();
            match what.as_str() {
                "type" => {
                    parser.expect('=');
                    let declared = parser.any_type();
                    parser.expect(';');
                    found.types.insert(name, declared);
                }
                "interface" => {
                    let above = parser
                        .take_word("extends")
                        .then(|| Type::Named(parser.word()));
                    let own = Type::Object(parser.members());
                    let declared = match above {
                        Some(above) => Type::Both(vec![above, own]),
                        None => own,
                    };
                    found.types.insert(name, declared);
                }
                "const" => {
                    parser.expect('=');
                    parser.expect('[');
                    let mut list = Vec::new();
                    while !parser.take(']') {
                        match parser.next() {
                            Token::Text(text) => list.push(text),
                            other => panic!("{other:?} in {name}"),
                        }
                        parser.take(',');
                    }
                    assert!(parser.take_word("as") && parser.take_word("const"));
                    parser.expect(';');
                    found.lists.insert(name, list);
                }
                other => panic!("{other} {name}"),
            }
        }
        found
    }

    pub fn list(&self, name: &str) -> &[String] {
        self.lists
            .get(name)
            .unwrap_or_else(|| panic!("there is no {name}"))
    }

    fn named(&self, name: &str) -> &Type {
        self.types
            .get(name)
            .unwrap_or_else(|| panic!("there is no {name}"))
    }

    /// The type of the result of a method of `Backend`.
    pub fn result_of(&self, method: &str) -> Type {
        let members = self.fields(self.named("Backend"));
        let found = members.into_iter().find(|(name, _)| name == method);
        found
            .unwrap_or_else(|| panic!("there is no method {method}"))
            .1
    }

    /// Names of the methods of `Backend`.
    pub fn methods(&self) -> Vec<String> {
        let members = self.fields(self.named("Backend"));
        members.into_iter().map(|(name, _)| name).collect()
    }

    /// All fields of an object that may be put together from several.
    fn fields(&self, of: &Type) -> Vec<(String, Type)> {
        match of {
            Type::Object(fields) => fields.clone(),
            Type::Both(parts) => parts.iter().flat_map(|part| self.fields(part)).collect(),
            Type::Named(name) => self.fields(self.named(name)),
            other => panic!("{other:?} has no fields"),
        }
    }

    /// The alternatives of a type, without names.
    fn alternatives(&self, of: &Type) -> Vec<Type> {
        match of {
            Type::Union(all) => all.iter().flat_map(|one| self.alternatives(one)).collect(),
            Type::Named(name) => self.alternatives(self.named(name)),
            Type::MemberOf(list) => {
                let members = self.list(list).iter();
                members.map(|text| Type::Literal(json!(text))).collect()
            }
            Type::Boolean => vec![Type::Literal(json!(true)), Type::Literal(json!(false))],
            Type::Both(_) => vec![Type::Object(self.fields(of))],
            other => vec![other.clone()],
        }
    }

    /// Compare a value with a type of this name. Says where they differ.
    pub fn check(&self, name: &str, value: &Value) -> Result<(), String> {
        self.check_type(&Type::Named(name.to_owned()), value)
    }

    pub fn check_type(&self, expected: &Type, value: &Value) -> Result<(), String> {
        self.compare(expected, value, "")
    }

    fn compare(&self, expected: &Type, value: &Value, at: &str) -> Result<(), String> {
        let alternatives = self.alternatives(expected);
        let mut reasons = Vec::new();
        for one in &alternatives {
            match self.compare_one(one, value, at) {
                Ok(()) => return Ok(()),
                Err(reason) => reasons.push((self.is_meant(one, value), reason)),
            }
        }
        // The alternative that has the same `kind` says what is wrong.
        reasons.sort_by_key(|(is_meant, _)| !is_meant);
        let (_, reason) = reasons.into_iter().next().expect("an alternative");
        Err(reason)
    }

    fn is_meant(&self, one: &Type, value: &Value) -> bool {
        let Type::Object(fields) = one else {
            return !value.is_object() && !value.is_null();
        };
        value.is_object()
            && fields.iter().all(|(name, of)| match of {
                Type::Literal(literal) => value.get(name) == Some(literal),
                _ => true,
            })
    }

    fn compare_one(&self, expected: &Type, value: &Value, at: &str) -> Result<(), String> {
        let differs = || Err(format!("{at}: {value} is not {expected:?}"));
        match (expected, value) {
            (Type::String, Value::String(_))
            | (Type::Number, Value::Number(_))
            | (Type::Null | Type::Nothing, Value::Null) => Ok(()),
            (Type::Literal(literal), value) => {
                let same =
                    literal == value || literal.as_f64().is_some_and(|n| value.as_f64() == Some(n));
                if same { Ok(()) } else { differs() }
            }
            (Type::Array(of), Value::Array(values)) => {
                let mut values = values.iter().enumerate();
                values.try_for_each(|(i, value)| self.compare(of, value, &format!("{at}[{i}]")))
            }
            (Type::Record(of), Value::Object(values)) => {
                let mut values = values.iter();
                values.try_for_each(|(key, value)| self.compare(of, value, &format!("{at}.{key}")))
            }
            (Type::Object(fields), Value::Object(values)) => {
                for (name, of) in fields {
                    let at = format!("{at}.{name}");
                    let value = values.get(name).ok_or_else(|| format!("{at} is missing"))?;
                    self.compare(of, value, &at)?;
                }
                let is_known = |key: &&String| fields.iter().any(|(name, _)| name == *key);
                match values.keys().find(|key| !is_known(key)) {
                    Some(key) => Err(format!("{at}.{key} is not in the contract")),
                    None => Ok(()),
                }
            }
            _ => differs(),
        }
    }

    /// Values of a type, in which every alternative occurs at least once.
    pub fn samples(&self, name: &str) -> Vec<Value> {
        self.samples_of(&Type::Named(name.to_owned()))
    }

    fn samples_of(&self, of: &Type) -> Vec<Value> {
        let alternatives = self.alternatives(of);
        alternatives
            .iter()
            .flat_map(|one| self.samples_of_one(one))
            .collect()
    }

    fn samples_of_one(&self, of: &Type) -> Vec<Value> {
        match of {
            Type::String => vec![json!("text")],
            Type::Number => vec![json!(1)],
            Type::Null => vec![Value::Null],
            Type::Literal(value) => vec![value.clone()],
            Type::Array(of) => vec![json!([]), Value::Array(self.samples_of(of))],
            Type::Record(of) => {
                let values = self.samples_of(of).into_iter().enumerate();
                let values: BTreeMap<String, Value> = values
                    .map(|(i, value)| (format!("key{i}"), value))
                    .collect();
                vec![json!({}), json!(values)]
            }
            Type::Object(fields) => {
                let columns: Vec<_> = fields
                    .iter()
                    .map(|(n, of)| (n, self.samples_of(of)))
                    .collect();
                let rows = columns
                    .iter()
                    .map(|(_, column)| column.len())
                    .max()
                    .unwrap_or(1);
                let row = |i: usize| -> Map<String, Value> {
                    let fields = columns.iter();
                    fields
                        .map(|(name, column)| ((*name).clone(), column[i % column.len()].clone()))
                        .collect()
                };
                (0..rows).map(|i| Value::Object(row(i))).collect()
            }
            other => panic!("{other:?} has no JSON"),
        }
    }
}

#[test]
fn types_are_understood() {
    let declared = Declarations::read(
        r#"
        /** Order of the strip. */
        export const KINDS = ["a", "b"] as const;
        export type Kind = (typeof KINDS)[number];
        export interface Named { name: string }
        export interface Item extends Named {
          readonly id: number; // unique
          kinds: Kind[];
          what: { kind: "none" } | { kind: "set"; value: string | null };
          extra: Record<string, string>;
        }
        export type Both = Named & { other: (Kind | null)[] };
        export interface Backend {
          items(filter: { text: string }, done: (item: Item) => void): Promise<Item[]>;
          on(handler: () => boolean): () => void;
        }
        "#,
    );
    let item = |what: Value| json!({"name": "", "id": 2, "kinds": ["b"], "what": what, "extra": {"x": "y"}});
    let check = |value: &Value| declared.check("Item", value);
    assert_eq!(check(&item(json!({"kind": "none"}))), Ok(()));
    let e = check(&item(json!({"kind": "set"}))).unwrap_err();
    assert_eq!(e, ".what.value is missing");
    let e = check(&item(json!({"kind": "none", "value": 1}))).unwrap_err();
    assert_eq!(e, ".what.value is not in the contract");
    assert!(
        declared
            .check("Both", &json!({"name": "", "other": ["a", null]}))
            .is_ok()
    );
    assert!(
        declared
            .check("Both", &json!({"name": "", "other": ["c"]}))
            .is_err()
    );
    let items = declared.result_of("items");
    assert!(
        declared
            .check_type(&items, &json!([item(json!({"kind": "none"}))]))
            .is_ok()
    );
    assert_eq!(declared.methods(), ["items", "on"]);
    let samples = declared.samples("Item");
    assert!(samples.iter().all(|sample| check(sample).is_ok()));
    let has = |what: Value| samples.iter().any(|sample| sample["what"] == what);
    assert!(has(json!({"kind": "none"})) && has(json!({"kind": "set", "value": null})));
}
