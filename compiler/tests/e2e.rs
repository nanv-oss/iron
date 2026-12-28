//! End-to-end tests: Iron source -> C -> native executable -> output.
//!
//! Tests that need a C compiler are skipped when no toolchain is available.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_ironc")
}

fn c_compiler_available() -> bool {
    if cfg!(windows) {
        Path::new(r"C:\Program Files (x86)\Microsoft Visual Studio\Installer\vswhere.exe").is_file()
            || std::env::var("IRON_CC").is_ok()
    } else {
        ["cc", "clang", "gcc"].iter().any(|cc| {
            Command::new(cc)
                .arg("--version")
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false)
        })
    }
}

fn project(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("iron_e2e_{}_{}", name, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for (path, contents) in files {
        let full = dir.join(path);
        if let Some(parent) = full.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(full, contents).unwrap();
    }
    dir
}

fn ironc(dir: &Path, args: &[&str]) -> Output {
    Command::new(bin())
        .args(args)
        .current_dir(dir)
        .output()
        .expect("failed to run ironc")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).to_string()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).to_string()
}

/// Compile and run, asserting success and that stdout contains `expected`.
fn expect_run(name: &str, files: &[(&str, &str)], expected: &str) {
    if !c_compiler_available() {
        eprintln!("skipping `{}`: no C compiler available", name);
        return;
    }
    let dir = project(name, files);
    let output = ironc(&dir, &["root.fe", "--run"]);
    assert!(
        output.status.success(),
        "{} failed\nstdout:\n{}\nstderr:\n{}",
        name,
        stdout(&output),
        stderr(&output)
    );
    let out = stdout(&output);
    assert!(
        out.contains(expected),
        "{}: expected output to contain {:?}, got:\n{}",
        name,
        expected,
        out
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Compile, run with runtime leak tracking, and assert a clean leak report
/// plus the expected stdout fragments in order.
fn expect_run_leak_check(name: &str, files: &[(&str, &str)], expected: &[&str]) {
    if !c_compiler_available() {
        eprintln!("skipping `{}`: no C compiler available", name);
        return;
    }
    let dir = project(name, files);
    let output = Command::new(bin())
        .args(["root.fe", "--run", "--leak-check"])
        .current_dir(&dir)
        .env("IRON_LEAK_VERBOSE", "1")
        .output()
        .expect("failed to run ironc");
    assert!(
        output.status.success(),
        "{} failed\nstdout:\n{}\nstderr:\n{}",
        name,
        stdout(&output),
        stderr(&output)
    );
    let err = stderr(&output);
    assert!(
        err.contains("leak check passed"),
        "{}: expected a clean leak check, got:\n{}\nstdout:\n{}",
        name,
        err,
        stdout(&output)
    );
    let out = stdout(&output);
    let mut pos = 0usize;
    for needle in expected {
        match out[pos..].find(needle) {
            Some(idx) => pos += idx + needle.len(),
            None => panic!(
                "{}: expected {:?} after offset {} in output:\n{}\nstderr:\n{}",
                name, needle, pos, out, err
            ),
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Check-only, expecting a compile error containing `expected`.
fn expect_error(name: &str, files: &[(&str, &str)], expected: &str) {
    let dir = project(name, files);
    let output = ironc(&dir, &["root.fe", "--check"]);
    assert!(!output.status.success(), "{} unexpectedly succeeded", name);
    let err = stderr(&output);
    assert!(
        err.contains(expected),
        "{}: expected error containing {:?}, got:\n{}",
        name,
        expected,
        err
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn hello_world_runs() {
    expect_run(
        "hello",
        &[("root.fe", "fn main() {\n    println!(\"Hello, Iron!\");\n}\n")],
        "Hello, Iron!",
    );
}

#[test]
fn structs_methods_and_control_flow() {
    expect_run(
        "structs",
        &[(
            "root.fe",
            r#"
struct Counter {
    value: i32,
}

extend Counter {
    fn new() -> Self {
        Self { value: 0 }
    }
    fn add(&mut self, n: i32) {
        self.value += n;
    }
    fn get(&self) -> i32 {
        self.value
    }
}

fn main() {
    let mut c = Counter::new();
    for i in 1..=4 {
        c.add(i);
    }
    if c.get() == 10 {
        println!("ten");
    } else {
        println!("not ten: {}", c.get());
    }
}
"#,
        )],
        "ten",
    );
}

#[test]
fn enums_match_and_question_mark() {
    expect_run(
        "enums",
        &[(
            "root.fe",
            r#"
enum Shape {
    Circle(f64),
    Rect { w: f64, h: f64 },
}

fn area(s: Shape) -> f64 {
    when s {
        Shape::Circle(r) => 3.0 * r * r,
        Shape::Rect { w, h } => w * h,
    }
}

fn half(n: i32) -> Result<i32, String> {
    if n % 2 != 0 {
        return Err(String::from("odd"));
    }
    Ok(n / 2)
}

fn quarter(n: i32) -> Result<i32, String> {
    let h = half(n)?;
    let q = half(h)?;
    Ok(q)
}

fn main() {
    println!("{}", area(Shape::Circle(2.0)));
    println!("{}", area(Shape::Rect { w: 3.0, h: 4.0 }));
    when quarter(8) {
        Ok(v) => println!("quarter = {}", v),
        Err(e) => println!("error: {}", e),
    }
    when quarter(6) {
        Ok(v) => println!("quarter = {}", v),
        Err(e) => println!("error: {}", e),
    }
}
"#,
        )],
        "error: odd",
    );
}

#[test]
fn generics_option_result_and_traits() {
    expect_run(
        "generics",
        &[(
            "root.fe",
            r#"
trait Named {
    fn name(&self) -> String;
}

struct Pair<A, B> {
    first: A,
    second: B,
}

extend<A, B> Pair<A, B> {
    fn new(first: A, second: B) -> Self {
        Self { first, second }
    }
    fn swap(self) -> Pair<B, A> {
        Pair { first: self.second, second: self.first }
    }
}

struct User {
    username: String,
}

extend User with Named {
    fn name(&self) -> String {
        self.username.clone()
    }
}

fn identity<T>(value: T) -> T {
    value
}

fn show_name<T: Named>(value: &T) -> String {
    value.name()
}

fn main() {
    let p = Pair::new(1, "two");
    let q = p.swap();
    println!("{} {}", q.first, q.second);
    println!("{}", identity(42));
    let user = User { username: String::from("ada") };
    println!("{}", show_name(&user));
    let maybe: Option<i32> = Some(3);
    println!("{}", maybe.unwrap());
}
"#,
        )],
        "ada",
    );
}

#[test]
fn vectors_slices_and_strings() {
    expect_run(
        "collections",
        &[(
            "root.fe",
            r#"
fn sum(values: &[i32]) -> i32 {
    let mut total = 0;
    for v in values {
        total += *v;
    }
    total
}

fn main() {
    let mut numbers = vec![1, 2, 3];
    numbers.push(4);
    println!("sum = {}", sum(&numbers));
    println!("len = {}", numbers.len());
    let mut s = String::from("iron");
    s.push_str("!");
    println!("{}", s);
    println!("{}", format!("{} + {} = {}", 1, 2, 3));
}
"#,
        )],
        "sum = 10",
    );
}

#[test]
fn modules_run() {
    expect_run(
        "modules",
        &[
            ("root.fe", "mod math;\n\nuse math::add;\n\nfn main() {\n    println!(\"{}\", add(2, 3));\n}\n"),
            ("math.fe", "pub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n"),
        ],
        "5",
    );
}

#[test]
fn public_extern_declarations_import_from_modules() {
    expect_run(
        "public_extern",
        &[
            (
                "root.fe",
                "mod cmath;\nuse cmath::abs;\nfn main() {\n    println!(\"{}\", unsafe { abs(-7) });\n}\n",
            ),
            (
                "cmath.fe",
                "pub extern \"C\" {\n    fn abs(value: c_int) -> c_int;\n}\n",
            ),
        ],
        "7",
    );
}

#[test]
fn derive_macros_run() {
    expect_run_leak_check(
        "derive_macros",
        &[(
            "root.fe",
            r#"
@derive(Debug, Clone, Default, PartialEq, Eq, Hash)
struct Point {
    x: i32,
    y: i32,
    name: String,
    tags: Vec<i32>,
}

@derive(Debug, Clone, PartialEq, Eq)
enum Color {
    Red,
    Rgb(i32, i32, i32),
}

fn main() {
    let p = Point {
        x: 1,
        y: 2,
        name: String::from("origin"),
        tags: vec![3, 4],
    };
    let q = p.clone();
    println!("clone_eq={}", p == q);
    let other = Point {
        x: 9,
        y: 2,
        name: String::from("origin"),
        tags: vec![3, 4],
    };
    println!("clone_ne={}", p != other);
    let d = Point::default();
    println!("default={} {} {}", d.x, d.y, d.name.len());
    let red = Color::Red;
    let rgb = Color::Rgb(1, 2, 3);
    println!("color_eq={}", red == red.clone());
    println!("color_ne={}", red != rgb.clone());
    println!("debug={:?}", p);
}
"#,
        )],
        &[
            "clone_eq=true",
            "clone_ne=true",
            "default=0 0 0",
            "color_eq=true",
            "color_ne=true",
            "Point { x: 1, y: 2, name: \"origin\", tags: [3, 4] }",
        ],
    );
}

#[test]
fn debug_formatting() {
    expect_run(
        "debug",
        &[(
            "root.fe",
            r#"
enum Status {
    Idle,
    Busy(i32),
}

struct Point {
    x: i32,
    y: i32,
}

fn main() {
    let p = Point { x: 1, y: 2 };
    println!("{:?}", p);
    println!("{:?}", Status::Busy(4));
    println!("{:?}", vec![1, 2, 3]);
}
"#,
        )],
        "Point { x: 1, y: 2 }",
    );
}

#[test]
fn test_runner_reports_pass() {
    if !c_compiler_available() {
        eprintln!("skipping test runner check: no C compiler available");
        return;
    }
    let dir = project(
        "test_runner",
        &[(
            "root.fe",
            r#"
fn add(a: i32, b: i32) -> i32 {
    a + b
}

@test
fn addition_works() {
    assert_eq!(add(2, 2), 4);
}

@test
fn strings_work() {
    let name = String::from("Iron");
    assert_eq!(name, "Iron");
}

fn main() {}
"#,
        )],
    );
    let output = ironc(&dir, &["test", "root.fe"]);
    assert!(
        output.status.success(),
        "test run failed\nstdout:\n{}\nstderr:\n{}",
        stdout(&output),
        stderr(&output)
    );
    let out = stdout(&output);
    assert!(out.contains("PASS addition_works"), "{}", out);
    assert!(out.contains("PASS strings_work"), "{}", out);
    assert!(out.contains("2 passed, 0 failed"), "{}", out);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn rejects_use_after_move() {
    expect_error(
        "move",
        &[(
            "root.fe",
            r#"
fn consume(s: String) {
    println!("{}", s);
}

fn main() {
    let s = String::from("x");
    consume(s);
    println!("{}", s);
}
"#,
        )],
        "use of moved value",
    );
}

#[test]
fn rejects_unsatisfied_trait_bound() {
    expect_error(
        "trait_bound",
        &[(
            "root.fe",
            r#"
trait Drawable {
    fn draw(&self);
}

fn render<T: Drawable>(shape: &T) {
    shape.draw();
}

fn main() {
    render(&42);
}
"#,
        )],
        "trait bound",
    );
}

#[test]
fn rejects_non_exhaustive_match() {
    expect_error(
        "exhaustive",
        &[(
            "root.fe",
            r#"
enum Color {
    Red,
    Green,
    Blue,
}

fn name(c: Color) -> &str {
    when c {
        Color::Red => "red",
        Color::Green => "green",
    }
}

fn main() {}
"#,
        )],
        "non-exhaustive when",
    );
}

#[test]
fn hashmap_runs() {
    expect_run(
        "hashmap",
        &[(
            "root.fe",
            r#"
fn main() {
    let mut counts: HashMap<i32, i32> = HashMap::new();
    let numbers = vec![1, 2, 1, 3, 1];
    for n in numbers {
        let current = counts.get(n).unwrap_or(0);
        counts.insert(n, current + 1);
    }
    println!("len = {}", counts.len());
    println!("ones = {}", counts.get(1).unwrap());
    println!("contains 2 = {}", counts.contains_key(2));
    let old = counts.insert(2, 9);
    println!("old = {}", old.unwrap());
    println!("removed = {}", counts.remove(3).unwrap());
}
"#,
        )],
        "removed = 1",
    );
}

#[test]
fn dyn_traits_run() {
    expect_run(
        "dyn_traits",
        &[(
            "root.fe",
            r#"
trait Shape {
    fn area(&self) -> f64;
    fn name(&self) -> String;
}

struct Square { side: f64 }

extend Square with Shape {
    fn area(&self) -> f64 { self.side * self.side }
    fn name(&self) -> String { String::from("square") }
}

fn describe(shape: &dyn Shape) -> String {
    format!("{} area {}", shape.name(), shape.area())
}

fn main() {
    let s = Square { side: 3.0 };
    println!("{}", describe(&s));
    let dynamic: &dyn Shape = &s;
    println!("{}", dynamic.name());
}
"#,
        )],
        "square area 9",
    );
}

#[test]
fn dynamic_any_runs() {
    expect_run(
        "any",
        &[(
            "root.fe",
            r#"
fn describe(value: any) -> String {
    when value {
        any::Int(n) => format!("int {}", n),
        any::String(s) => format!("string {}", s),
        any::Bool(b) => format!("bool {}", b),
        _ => String::from("other"),
    }
}

fn main() {
    let mut value: any = 100;
    println!("{}", describe(value));
    value = "hello";
    println!("{}", describe(value));
    value = true;
    println!("{}", describe(value));
    value = 1.5;
    println!("{:?}", value);
    println!("{}", describe(value));
}
"#,
        )],
        "Float(1.5)",
    );
}

#[test]
fn classes_run() {
    expect_run(
        "classes",
        &[(
            "root.fe",
            r#"
class Counter {
    value: i32,

    fn new() -> Self {
        Self { value: 0 }
    }

    fn add(&mut self, n: i32) {
        self.value += n;
    }

    fn get(&self) -> i32 {
        self.value
    }
}

fn main() {
    let mut c = Counter::new();
    c.add(2);
    c.add(3);
    println!("{}", c.get());
}
"#,
        )],
        "5",
    );
}

#[test]
fn let_patterns_run() {
    expect_run(
        "let_patterns",
        &[(
            "root.fe",
            r#"
fn main() {
    let maybe: Option<i32> = Some(7);
    if let Some(value) = maybe {
        println!("value = {}", value);
    }
    let numbers = vec![1, 2];
    let mut i = 0;
    while let Some(n) = numbers.get(i) {
        println!("n = {}", n);
        i += 1;
    }
}
"#,
        )],
        "n = 2",
    );
}

#[test]
fn closures_run() {
    expect_run(
        "closures",
        &[(
            "root.fe",
            r#"
fn apply(f: fn(i32) -> i32, value: i32) -> i32 {
    f(value)
}

fn main() {
    let double = fn(x: i32) { x * 2 };
    println!("{}", apply(double, 21));
    println!("{}", apply(fn(x: i32) { x + 1 }, 41));
}
"#,
        )],
        "42",
    );
}

#[test]
fn capturing_closures_run() {
    expect_run_leak_check(
        "capturing_closures",
        &[(
            "root.fe",
            r#"
fn apply(f: fn(i32) -> i32, value: i32) -> i32 {
    f(value)
}

fn main() {
    let base = 10;
    let add = fn(x: i32) { x + base };
    println!("{}", add(5));
    println!("{}", apply(fn(x: i32) { x + base }, 7));

    let mut counter = 0;
    let bump = fn(step: i32) -> i32 {
        counter += step;
        counter
    };
    let first = bump(2);
    let second = bump(3);
    println!("{} {}", first, second);
    println!("outer = {}", counter);

    let name = String::from("Iron");
    let greet = fn(suffix: &str) {
        println!("{}{}", name, suffix);
    };
    greet("!");
}
"#,
        )],
        &["15", "17", "2 5", "outer = 0", "Iron!"],
    );
}

#[test]
fn defer_runs_lifo_and_on_early_return() {
    expect_run_leak_check(
        "defer",
        &[(
            "root.fe",
            r#"
fn order() {
    defer println!("first");
    defer { println!("second"); }
    println!("body");
}

fn early() -> i32 {
    defer println!("early cleanup");
    return 7;
}

fn main() {
    order();
    println!("{}", early());
    let owned = String::from("owned");
    defer println!("deferred {}", owned);
    println!("after");
}
"#,
        )],
        &[
            "body",
            "second",
            "first",
            "early cleanup",
            "7",
            "after",
            "deferred owned",
        ],
    );
}

#[test]
fn defer_runs_in_closures() {
    expect_run_leak_check(
        "defer_closure",
        &[(
            "root.fe",
            r#"
fn main() {
    let f = fn(x: i32) -> i32 {
        defer println!("closure defer {}", x);
        let y = 2;
        defer println!("closure y = {}", y);
        return x + y;
    };
    println!("result = {}", f(40));
}
"#,
        )],
        &["closure y = 2", "closure defer 40", "result = 42"],
    );
}

#[test]
fn defer_runs_before_drops_and_on_question_mark_return() {
    expect_run_leak_check(
        "defer_drops",
        &[(
            "root.fe",
            r#"
struct Guard {
    name: String,
}

extend Guard with Drop {
    fn drop(&mut self) {
        println!("drop {}", self.name);
    }
}

fn maybe(ok: bool) -> Option<i32> {
    defer println!("maybe cleanup");
    let value: Option<i32> = if ok { Some(1) } else { None };
    let v = value?;
    Some(v + 1)
}

fn main() {
    let guard = Guard { name: String::from("g") };
    defer println!("defer {}", guard.name);
    when maybe(false) {
        Some(v) => println!("some {}", v),
        None => println!("none"),
    }
    when maybe(true) {
        Some(v) => println!("some {}", v),
        None => println!("none"),
    }
}
"#,
        )],
        &[
            "maybe cleanup",
            "none",
            "maybe cleanup",
            "some 2",
            "defer g",
            "drop g",
        ],
    );
}

#[test]
fn defer_runs_only_when_reached() {
    expect_run_leak_check(
        "defer_conditional",
        &[(
            "root.fe",
            r#"
fn maybe(flag: bool) {
    defer println!("always");
    if flag {
        defer println!("conditional");
    }
    println!("body");
}

fn main() {
    maybe(true);
    maybe(false);
    let mut value = 1;
    defer {
        let message = String::from("updated");
        println!("{} {}", message, value);
    }
    value = 2;
    println!("after");
}
"#,
        )],
        &[
            "body",
            "conditional",
            "always",
            "body",
            "always",
            "after",
            "updated 2",
        ],
    );
}

#[test]
fn defer_rejects_control_flow_and_nested_block_locals() {
    expect_error(
        "defer_return",
        &[(
            "root.fe",
            "fn main() {\n    defer {\n        return;\n    }\n}\n",
        )],
        "`return` is not allowed inside a deferred action",
    );
    expect_error(
        "defer_nested",
        &[(
            "root.fe",
            "fn main() {\n    defer {\n        defer println!(\"nested\");\n    }\n}\n",
        )],
        "cannot nest `defer` inside a deferred action",
    );
    expect_error(
        "defer_nested_local",
        &[(
            "root.fe",
            "fn main() {\n    {\n        let hidden = 1;\n        defer println!(\"{}\", hidden);\n    }\n}\n",
        )],
        "deferred action cannot reference `hidden` declared in a nested block",
    );
    expect_error(
        "defer_try",
        &[(
            "root.fe",
            "fn helper() -> Option<i32> { Some(1) }\nfn main() {\n    defer {\n        let value = helper()?;\n    }\n}\n",
        )],
        "`?` is not allowed inside a deferred action",
    );
}

#[test]
fn while_condition_is_reevaluated() {
    expect_run_leak_check(
        "while_reeval",
        &[(
            "root.fe",
            r#"
fn main() {
    let mut i = 0;
    while unsafe {
        i += 1;
        i < 4
    } {
        println!("tick {}", i);
    }
}
"#,
        )],
        &["tick 1", "tick 2", "tick 3"],
    );
}

#[test]
fn threads_run() {
    expect_run(
        "threads",
        &[(
            "root.fe",
            r#"
use std::thread;

fn worker() {
    println!("worker");
}

fn main() {
    let handle = thread::spawn(worker);
    handle.join();
    println!("joined");
}
"#,
        )],
        "joined",
    );
}

#[test]
fn std_fs_runs() {
    expect_run(
        "std_fs",
        &[(
            "root.fe",
            r#"
use std::fs;

fn main() -> Result<(), String> {
    fs::write("data.txt", "iron")?;
    let text = fs::read_to_string("data.txt")?;
    println!("read = {}", text);
    println!("exists = {}", fs::exists("data.txt"));
    fs::remove_file("data.txt")?;
    Ok(())
}
"#,
        )],
        "read = iron",
    );
}

#[test]
fn string_extended_methods_run() {
    expect_run_leak_check(
        "string_extended",
        &[(
            "root.fe",
            r#"
fn main() {
    let mut s = String::with_capacity(8);
    s.push_str("  Hello, Iron!  ");
    println!("trim=[{}]", s.trim());
    println!("trim_start=[{}]", s.trim_start());
    println!("trim_end=[{}]", s.trim_end());
    println!("find={} rfind={}", s.find("l"), s.rfind("l"));
    println!("slice=[{}] sub=[{}]", s.slice(2, 7), s.substring(2, 7));
    println!("replace=[{}]", s.replace("Iron", "Rust"));
    println!("repeat={} reverse={}", "ab".repeat(3), "abc".reverse());
    let u = "h\u{00e9}llo";
    println!("chars={} cp1={} b1={}", u.char_len(), u.char_at(1), u.byte_at(1));
    let t = "Hello";
    println!("str_find={} out={}", t.find("lo"), t.char_at(99));
    let rev = u.reverse();
    println!("rev_chars={} rev_first={}", rev.char_len(), rev.char_at(0));
    let mut cap = String::with_capacity(4);
    cap.push_str("xy");
    println!("cap={}", cap);
}
"#,
        )],
        &[
            "trim=[Hello, Iron!]",
            "trim_start=[Hello, Iron!  ]",
            "trim_end=[  Hello, Iron!]",
            "find=4 rfind=5",
            "slice=[Hello] sub=[Hello]",
            "replace=[  Hello, Rust!  ]",
            "repeat=ababab reverse=cba",
            "chars=5 cp1=233 b1=195",
            "str_find=3 out=-1",
            "rev_chars=5 rev_first=111",
            "cap=xy",
        ],
    );
}

#[test]
fn string_methods_reject_bad_arguments() {
    expect_error(
        "string_method_args",
        &[(
            "root.fe",
            r#"
fn main() {
    let s = String::from("abc");
    let _ = s.slice(1);
}
"#,
        )],
        "takes two arguments",
    );
}

#[test]
fn std_fs_extended_runs() {
    expect_run_leak_check(
        "std_fs_extended",
        &[(
            "root.fe",
            r#"
use std::fs;

fn main() -> Result<(), String> {
    let base = "iron_fs_test";
    if fs::exists(base) {
        fs::remove_dir_all(base)?;
    }
    fs::create_dir_all("iron_fs_test/a/b")?;
    println!("dir={} file={}", fs::is_dir(base), fs::is_file(base));
    let p = "iron_fs_test/a/b/data.txt";
    fs::write(p, "hello")?;
    fs::append(p, " world")?;
    println!("content={}", fs::read_to_string(p)?);
    println!("is_file={} exists={}", fs::is_file(p), fs::exists(p));
    fs::copy(p, "iron_fs_test/a/b/copy.txt")?;
    println!("copy={}", fs::read_to_string("iron_fs_test/a/b/copy.txt")?);
    fs::rename("iron_fs_test/a/b/copy.txt", "iron_fs_test/a/b/moved.txt")?;
    println!("renamed={} old={}", fs::exists("iron_fs_test/a/b/moved.txt"), fs::exists("iron_fs_test/a/b/copy.txt"));
    let names = fs::read_dir("iron_fs_test/a/b")?;
    println!("names={}", names.len());
    let mut found = false;
    for name in &names {
        if name.as_str() == "moved.txt" {
            found = true;
        }
    }
    println!("found={}", found);
    fs::remove_file(p)?;
    fs::remove_file("iron_fs_test/a/b/moved.txt")?;
    fs::remove_dir("iron_fs_test/a/b")?;
    fs::remove_dir_all(base)?;
    println!("done={}", !fs::exists(base));
    Result::Ok(())
}
"#,
        )],
        &[
            "dir=true file=false",
            "content=hello world",
            "is_file=true exists=true",
            "copy=hello world",
            "renamed=true old=false",
            "names=2",
            "found=true",
            "done=true",
        ],
    );
}

#[test]
fn std_fs_stream_runs() {
    expect_run_leak_check(
        "std_fs_stream",
        &[(
            "root.fe",
            r#"
use std::fs;

fn main() -> Result<(), String> {
    if fs::exists("stream_test.txt") {
        fs::remove_file("stream_test.txt")?;
    }
    let mut out = fs::create("stream_test.txt")?;
    out.write("alpha\nbeta\n")?;
    out.flush()?;
    println!("open_out={}", out.is_open());
    out.close()?;
    println!("closed={}", out.is_open());
    when out.write("x") {
        Ok(_) => println!("closed_write=ok"),
        Err(_) => println!("closed_write=err"),
    }
    let mut app = fs::open_append("stream_test.txt")?;
    app.write("gamma")?;
    app.close()?;
    let mut input: fs::File = fs::open("stream_test.txt")?;
    when input.read_line()? {
        Some(line) => println!("line1={}", line),
        None => println!("line1=none"),
    }
    println!("tell1={}", input.tell()?);
    when input.read_line()? {
        Some(line) => println!("line2={}", line),
        None => println!("line2=none"),
    }
    when input.read_line()? {
        Some(line) => println!("line3={}", line),
        None => println!("line3=none"),
    }
    when input.read_line()? {
        Some(line) => println!("line4={}", line),
        None => println!("line4=none"),
    }
    input.seek(0)?;
    let all = input.read_to_string()?;
    println!("all={}", all.replace("\n", "|"));
    input.close()?;

    let mut rw = fs::open_read_write("stream_rw.txt")?;
    rw.write("hello")?;
    rw.flush()?;
    rw.seek(0)?;
    println!("rw={}", rw.read_to_string()?);
    rw.close()?;

    {
        let mut dropped = fs::create("stream_drop.txt")?;
        dropped.write("auto")?;
    }
    println!("drop_content={}", fs::read_to_string("stream_drop.txt")?);
    fs::remove_file("stream_drop.txt")?;

    when fs::open("stream_missing_file.txt") {
        Ok(mut stream) => {
            stream.close()?;
            println!("missing=ok");
        }
        Err(_) => println!("missing=err"),
    }

    fs::remove_file("stream_test.txt")?;
    fs::remove_file("stream_rw.txt")?;

    let mut mode_file = fs::open_mode("stream_mode.txt", fs::OpenMode::Write)?;
    mode_file.write("mode")?;
    mode_file.close()?;
    println!("mode={}", fs::read_to_string("stream_mode.txt")?);
    fs::remove_file("stream_mode.txt")?;
    Result::Ok(())
}
"#,
        )],
        &[
            "open_out=true",
            "closed=false",
            "closed_write=err",
            "line1=alpha",
            "tell1=6",
            "line2=beta",
            "line3=gamma",
            "line4=none",
            "all=alpha|beta|gamma",
            "rw=hello",
            "drop_content=auto",
            "missing=err",
            "mode=mode",
        ],
    );
}

#[test]
fn std_json_runs() {
    expect_run_leak_check(
        "std_json",
        &[(
            "root.fe",
            r#"
use std::json;

fn main() {
    let text = "{\"name\":\"Iron\",\"version\":1.5,\"tags\":[\"fast\",\"safe\"],\"ok\":true,\"empty\":null}";
    when json::parse(text) {
        Ok(v) => {
            println!("roundtrip={}", v.to_string());
            println!("null={} bool={}", v.is_null(), v.as_bool().is_some());
            when v.as_object() {
                Some(entries) => {
                    println!("entries={}", entries.len());
                    for entry in entries {
                        println!("key={}", entry.0.as_str());
                    }
                }
                None => println!("no_object"),
            }
        }
        Err(e) => println!("parse_error={}", e),
    }
    let n = json::parse("42").unwrap();
    println!("int={}", n.as_i64().unwrap());
    let f = json::parse("1.5").unwrap();
    println!("num={} nonint={}", f.as_f64().unwrap(), f.as_i64().is_none());
    let b = json::parse("true").unwrap();
    println!("bool={}", b.as_bool().unwrap());
    let s = json::parse("\"h\\u00e9\\ud83d\\ude00\"").unwrap();
    println!("str_chars={} cp1={}", s.as_str().unwrap().char_len(), s.as_str().unwrap().char_at(1));
    let a = json::parse("[1,2,3]").unwrap();
    println!("arr_len={}", a.as_array().unwrap().len());
    let nul = json::parse("null").unwrap();
    println!("null={}", nul.is_null());
    let nested = json::parse("{\"a\":[1,2,{\"b\":\"x\"}],\"c\":false}").unwrap();
    println!("nested={}", json::stringify(&nested));
    let escaped = json::parse("\"line\\nquote\\\"tab\\t\"").unwrap();
    println!("escaped={}", escaped.stringify());
    let manual = json::Json::Object(vec![
        (String::from("n"), json::Json::Number(0.1)),
        (String::from("s"), json::Json::String(String::from("ok"))),
    ]);
    println!("manual={}", manual.to_string());
    when json::parse("[1,]") {
        Ok(_) => println!("trailing=ok"),
        Err(_) => println!("trailing=err"),
    }
    when json::parse("\"\\ud800\"") {
        Ok(_) => println!("surrogate=ok"),
        Err(_) => println!("surrogate=err"),
    }
    when json::parse("01") {
        Ok(_) => println!("leading=ok"),
        Err(_) => println!("leading=err"),
    }
}
"#,
        )],
        &[
            "roundtrip={\"name\":\"Iron\",\"version\":1.5,\"tags\":[\"fast\",\"safe\"],\"ok\":true,\"empty\":null}",
            "null=false bool=false",
            "entries=5",
            "key=name",
            "key=version",
            "key=tags",
            "key=ok",
            "key=empty",
            "int=42",
            "num=1.5 nonint=true",
            "bool=true",
            "str_chars=3 cp1=233",
            "arr_len=3",
            "null=true",
            "nested={\"a\":[1,2,{\"b\":\"x\"}],\"c\":false}",
            "escaped=\"line\\nquote\\\"tab\\t\"",
            "manual={\"n\":0.1,\"s\":\"ok\"}",
            "trailing=err",
            "surrogate=err",
            "leading=err",
        ],
    );
}

#[test]
fn std_json_numbers_roundtrip() {
    expect_run_leak_check(
        "std_json_numbers",
        &[(
            "root.fe",
            r#"
use std::json;

fn main() {
    let values = vec![0.0, 1.0, -1.0, 0.1, 1.5, 0.30000000000000004, 1e20, 1e-5, 3.141592653589793, 1234567890123456.0];
    let mut ok = 0;
    for value in values {
        let text = json::stringify(&json::Json::Number(value));
        when json::parse(text.as_str()) {
            Ok(parsed) => {
                if parsed.as_f64().unwrap() == value {
                    ok += 1;
                }
            }
            Err(_) => {}
        }
    }
    println!("roundtrip={}", ok);
    when json::parse("1e309") {
        Ok(_) => println!("overflow=ok"),
        Err(_) => println!("overflow=err"),
    }
    when json::parse("1e-400") {
        Ok(_) => println!("underflow=ok"),
        Err(_) => println!("underflow=err"),
    }
}
"#,
        )],
        &["roundtrip=10", "overflow=err", "underflow=err"],
    );
}

#[test]
fn std_marshal_runs() {
    expect_run_leak_check(
        "std_marshal",
        &[(
            "root.fe",
            r#"
use std::marshal;

fn main() {
    when marshal::CString::new("iron") {
        Ok(c) => {
            println!("cstr={} len={} empty={}", c.as_str(), c.len(), c.is_empty());
            println!("owned={}", c.to_string());
            when marshal::string_from_cstr(c.as_ptr()) {
                Some(v) => println!("from_ptr={}", v),
                None => println!("from_ptr=none"),
            }
            println!("str_from_ptr={}", marshal::str_from_cstr(c.as_ptr()));
            let moved = c.into_string();
            println!("into={}", moved);
        }
        Err(_) => println!("err"),
    }
    when marshal::CString::new("a\u{0}b") {
        Ok(_) => println!("nul=ok"),
        Err(_) => println!("nul=err"),
    }
    let null = 0 as *const c_char;
    when marshal::string_from_cstr(null) {
        Some(_) => println!("null=some"),
        None => println!("null=none"),
    }
    println!("null_str=[{}]", marshal::str_from_cstr(null));
    let units = marshal::utf8_to_utf16("A\u{1F600}\u{00e9}");
    println!("units={} u1={} u2={}", units.len(), units[1], units[2]);
    when marshal::utf16_to_utf8(&units) {
        Ok(s) => println!("utf8_len={} cp0={}", s.char_len(), s.char_at(0)),
        Err(_) => println!("utf8_err"),
    }
    let bad = vec![0xD800u16];
    when marshal::utf16_to_utf8(&bad) {
        Ok(_) => println!("bad=ok"),
        Err(_) => println!("bad=err"),
    }
    let pair = vec![0xD83Du16, 0xDE00u16];
    when marshal::utf16_to_utf8(&pair) {
        Ok(s) => println!("pair_chars={} cp0={}", s.char_len(), s.char_at(0)),
        Err(_) => println!("pair_err"),
    }
}
"#,
        )],
        &[
            "cstr=iron len=4 empty=false",
            "owned=iron",
            "from_ptr=iron",
            "str_from_ptr=iron",
            "into=iron",
            "nul=err",
            "null=none",
            "null_str=[]",
            "units=4 u1=55357 u2=56832",
            "utf8_len=3 cp0=65",
            "bad=err",
            "pair_chars=1 cp0=128512",
        ],
    );
}

#[test]
fn std_mem_alloc_free_run() {
    expect_run_leak_check(
        "std_mem",
        &[(
            "root.fe",
            r#"
use std::mem;

fn put(ptr: *mut u8, offset: usize, value: u8) {
    let slot = (ptr as usize + offset) as *mut u8;
    unsafe {
        *slot = value;
    }
}

fn get(ptr: *const u8, offset: usize) -> u8 {
    let slot = (ptr as usize + offset) as *const u8;
    unsafe {
        *slot
    }
}

fn main() {
    let raw = mem::alloc(4) as *mut u8;
    println!("nonnull={}", raw != 0 as *mut u8);
    put(raw, 0, 104);
    put(raw, 1, 105);
    println!("bytes={}{}", get(raw as *const u8, 0) as char, get(raw as *const u8, 1) as char);
    mem::free(raw as *mut c_void);
    mem::free(0 as *mut c_void);
}
"#,
        )],
        &["nonnull=true", "bytes=hi"],
    );
}

#[test]
fn std_fs_ergonomic_runs() {
    expect_run_leak_check(
        "std_fs_ergonomic",
        &[(
            "root.fe",
            r#"
use std::fs;

fn main() -> Result<(), String> {
    let base = "iron_fs_ergo";
    if fs::exists(base) {
        fs::remove_dir_all(base)?;
    }
    fs::create_dir_all("iron_fs_ergo/a/b")?;

    let p = fs::Path::new("iron_fs_ergo/a/b/file.tar.gz");
    println!("path={}", p.file_name().unwrap() == "file.tar.gz" && p.file_stem().unwrap() == "file.tar" && p.extension().unwrap() == "gz");
    println!("parent={}", p.parent().unwrap().as_str() == "iron_fs_ergo/a/b");
    println!("ext={}", p.with_extension("txt").file_name().unwrap() == "file.tar.txt");
    println!("ext_dot={}", p.with_extension(".md").file_name().unwrap() == "file.tar.md");
    println!("ext_none={}", p.with_extension("").file_name().unwrap() == "file.tar");
    println!("with_name={}", p.with_file_name("other.bin").file_name().unwrap() == "other.bin");
    let mut pushed = fs::Path::new("one");
    pushed.push("two");
    pushed.push("three");
    let popped = pushed.pop();
    println!("pushpop={} {}", pushed.as_str() == "one/two", popped);
    let norm = fs::Path::new("x/./y/../z/./w").normalize();
    println!("normalize={} {}", norm.as_str() == "x/z/w", fs::Path::new("/a/../b").normalize().as_str() == "/b");
    println!("helpers={}", fs::parent("a/b/c").unwrap() == "a/b" && fs::parent("single").is_none() && fs::parent("/top").unwrap() == "/" && fs::file_name("a/b/c.txt").unwrap() == "c.txt" && fs::extension("a/b/c.txt").unwrap() == "txt" && fs::file_stem("a/b.c").unwrap() == "b" && fs::with_extension("a/b.c", "md") == "a/b.md" && fs::join("a", "b") == "a/b" && fs::join("a/b", "c") == "a/b/c" && fs::join("a", "/abs") == "/abs");
    println!("components={}", fs::components("a//b/./c").len() == 3 && fs::is_absolute("/x") && fs::is_absolute("C:\\x") && !fs::is_absolute("rel"));

    let notes = base.join("notes.txt");
    println!("str_write={}", notes.write("hello").is_ok() && notes.exists() && notes.read_to_string()? == "hello");
    println!("path_write={}", fs::Path::new(base).join("path.txt").write("path").is_ok());
    println!("str_bytes={}", "iron_fs_ergo/bytes.bin".write_bytes(&[0u8, 1u8, 255u8, 65u8]).is_ok());
    "iron_fs_ergo/bytes.bin".append_bytes(&[66u8])?;
    let bytes = "iron_fs_ergo/bytes.bin".read_bytes()?;
    println!("bytes={} {} {} {}", bytes.len(), bytes[0], bytes[2], bytes[4]);

    let copied = base.join("bytes_copy.bin");
    fs::copy(base.join("bytes.bin").as_str(), copied.as_str())?;
    let copy_bytes = copied.read_bytes()?;
    println!("binary_copy={}", copy_bytes.len() == 5 && copy_bytes[2] == 255 && copy_bytes[4] == 66);

    let mut out = fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open("iron_fs_ergo/opts.txt")?;
    out.write("abc")?;
    out.rewind()?;
    let first = out.read_to_string()?;
    println!("opts_rw={}", first == "abc");
    out.seek(1)?;
    out.seek_from_current(1)?;
    println!("tell={}", out.tell()?);
    out.seek_from_end(-1)?;
    let tail = out.read_line()?;
    println!("tail={}", tail.unwrap() == "c");
    out.close()?;

    let mut lines_file = fs::open_with("iron_fs_ergo/lines.txt", &fs::OpenOptions::new().write(true).create(true).truncate(true))?;
    lines_file.write_line("one")?;
    lines_file.write_line("two")?;
    lines_file.close()?;
    let lines = "iron_fs_ergo/lines.txt".read_lines()?;
    println!("lines={} {} {}", lines.len(), lines[0].as_str(), lines[1].as_str());

    let mut missing = fs::OpenOptions::new().read(true).write(true).create_new(true).open("iron_fs_ergo/created.txt")?;
    missing.write("new")?;
    missing.close()?;
    println!("created={}", "iron_fs_ergo/created.txt".read_to_string()? == "new");
    when fs::OpenOptions::new().write(true).create_new(true).open("iron_fs_ergo/created.txt") {
        Ok(mut f) => { f.close()?; println!("create_new=ok"); }
        Err(_) => println!("create_new=err"),
    }
    when fs::OpenOptions::new().append(true).open("iron_fs_ergo/no_such.txt") {
        Ok(mut f) => { f.close()?; println!("append_missing=ok"); }
        Err(_) => println!("append_missing=err"),
    }
    let mut appended = fs::OpenOptions::new().append(true).create(true).open("iron_fs_ergo/created.txt")?;
    appended.write("+more")?;
    appended.close()?;
    println!("appended={}", "iron_fs_ergo/created.txt".read_to_string()? == "new+more");

    let data = fs::Path::new("iron_fs_ergo/a/b/data.txt");
    data.write("hello")?;
    let meta = data.metadata()?;
    println!("meta={} {} {} {} {}", meta.len(), meta.is_file(), meta.is_dir(), meta.is_symlink(), meta.modified_millis() > 0);
    println!("meta2={}", meta.clone().len() == 5 && fs::file_size(data.as_str())? == 5 && fs::modified_millis(data.as_str())? > 0);
    data.set_readonly(true)?;
    println!("readonly={}", data.is_readonly() && data.metadata()?.is_readonly());
    data.set_readonly(false)?;
    println!("readonly_clear={}", !data.is_readonly());
    fs::set_readonly(data.as_str(), true)?;
    data.remove_file()?;
    println!("readonly_remove={}", !data.exists());

    let dir = base.join("list");
    dir.create_dir_all()?;
    dir.join("z.txt").write("z")?;
    dir.join("a.txt").write("a")?;
    dir.join("m.txt").write("m")?;
    let names = dir.read_dir()?;
    println!("sorted={} {} {} {}", names.len(), names[0].as_str(), names[1].as_str(), names[2].as_str());
    let entries = dir.entries()?;
    println!("entry={} {} {} {}", entries[0].file_name(), entries[0].path(), entries[0].is_file(), entries[0].read_to_string()?);
    println!("entry_path={}", entries[2].to_path().file_name().unwrap() == "z.txt" && entries[1].metadata()?.len() == 1);

    let tree = base.join("walk");
    tree.join("sub/deep").create_dir_all()?;
    tree.join("root.txt").write("r")?;
    tree.join("sub/deep/leaf.txt").write("l")?;
    tree.join("sub/top.txt").write("t")?;
    let walked = tree.walk()?;
    let listed = tree.list_files()?;
    println!("walk={} {} {}", walked.len(), walked[0].ends_with("walk"), walked[walked.len() - 1].ends_with("top.txt"));
    println!("list_files={} {} {}", listed.len(), listed[0].ends_with("root.txt"), listed[2].ends_with("top.txt"));

    let cwd = fs::current_dir()?;
    let tmp = fs::temp_dir()?;
    println!("env_dirs={} {} {}", cwd.is_absolute(), tmp.is_dir(), tmp.exists());
    let target = cwd.join("iron_fs_ergo/a");
    fs::set_current_dir(target.as_str())?;
    let now = fs::current_dir()?;
    println!("chdir={}", fs::canonicalize(now.as_str())? == fs::canonicalize(target.as_str())?);
    fs::set_current_dir(cwd.as_str())?;
    let canon = fs::canonicalize(base)?;
    let abs = fs::absolute("iron_fs_ergo/a/b")?;
    let expected_canon = cwd.join("iron_fs_ergo/a/b").canonicalize()?;
    let pcanon = fs::Path::new(base).canonicalize()?;
    println!("canonical={} {} {} {}", fs::is_absolute(canon.as_str()), abs.ends_with("b") && abs.contains("iron_fs_ergo"), pcanon.is_absolute(), fs::canonicalize(abs.as_str())? == expected_canon.as_str());

    entries[0].remove()?;
    println!("dir_entry_remove={}", !dir.join("a.txt").exists());
    let extra = fs::remove(base);
    println!("cleanup={} {}", extra.is_ok(), !fs::exists(base));
    Result::Ok(())
}
"#,
        )],
        &[
            "path=true",
            "parent=true",
            "ext=true",
            "ext_dot=true",
            "ext_none=true",
            "with_name=true",
            "pushpop=true true",
            "normalize=true true",
            "helpers=true",
            "components=true",
            "str_write=true",
            "path_write=true",
            "str_bytes=true",
            "bytes=5 0 255 66",
            "binary_copy=true",
            "opts_rw=true",
            "tell=2",
            "tail=true",
            "lines=2 one two",
            "created=true",
            "create_new=err",
            "append_missing=err",
            "appended=true",
            "meta=5 true false false true",
            "meta2=true",
            "readonly=true",
            "readonly_clear=true",
            "readonly_remove=true",
            "sorted=3 a.txt m.txt z.txt",
            "entry=a.txt iron_fs_ergo/list/a.txt true a",
            "entry_path=true",
            "walk=6 true true",
            "list_files=3 true true",
            "env_dirs=true true true",
            "chdir=true",
            "canonical=true true true true",
            "dir_entry_remove=true",
            "cleanup=true true",
        ],
    );
}

#[test]
fn std_math_runs() {
    expect_run_leak_check(
        "std_math",
        &[(
            "root.fe",
            r#"
use std::math;

fn close(a: f64, b: f64) -> bool {
    math::approx_eq(a, b)
}

fn main() {
    println!("consts={}", close(math::TAU, 2.0 * math::PI) && close(math::E, math::exp(1.0)));
    println!("consts2={}", close(math::SQRT_2 * math::SQRT_2, 2.0) && close(math::FRAC_PI_2, math::PI / 2.0) && close(math::FRAC_PI_4, math::PI / 4.0));
    println!("consts3={}", close(math::LN_2, math::ln(2.0)) && close(math::LN_10, math::ln(10.0)) && close(math::LOG2_E, 1.0 / math::LN_2) && close(math::LOG10_E, 1.0 / math::LN_10));
    println!("bounds={}", math::MAX_F64 > math::BIG_F64 && math::MIN_F64 < -math::BIG_F64 && math::MIN_POSITIVE_F64 < math::SMALL_F64 && math::MAX_F32 > math::BIG_F32 && math::MIN_F32 < -math::BIG_F32 && math::MIN_POSITIVE_F32 < math::SMALL_F32);
    println!("trig={}", close(math::sin(math::PI / 2.0), 1.0) && close(math::cos(0.0), 1.0) && close(math::tan(math::PI / 4.0), 1.0));
    println!("trig2={}", close(math::sin(math::PI / 6.0), 0.5) && close(math::sin(math::PI / 6.0) * math::sin(math::PI / 6.0) + math::cos(math::PI / 6.0) * math::cos(math::PI / 6.0), 1.0));
    println!("inverse={}", close(math::asin(1.0), math::FRAC_PI_2) && close(math::acos(0.0), math::FRAC_PI_2) && close(math::atan(1.0), math::FRAC_PI_4) && close(math::atan2(1.0, 1.0), math::FRAC_PI_4));
    println!("hyper={}", close(math::sinh(0.0), 0.0) && close(math::cosh(0.0), 1.0) && close(math::tanh(0.0), 0.0) && close(math::asinh(0.0), 0.0) && close(math::acosh(1.0), 0.0) && close(math::atanh(0.0), 0.0) && close(math::tanh(1.0), math::sinh(1.0) / math::cosh(1.0)));
    println!("exp={}", close(math::exp(0.0), 1.0) && close(math::exp2(10.0), 1024.0) && close(math::expm1(0.0), 0.0));
    println!("log={}", close(math::ln(math::E), 1.0) && close(math::log(math::E), 1.0) && close(math::log10(100.0), 2.0) && close(math::log2(8.0), 3.0) && close(math::log1p(0.0), 0.0) && close(math::log_base(8.0, 2.0), 3.0));
    println!("power={}", close(math::pow(2.0, 10.0), 1024.0) && close(math::sqrt(9.0), 3.0) && close(math::cbrt(27.0), 3.0) && close(math::hypot(3.0, 4.0), 5.0));
    println!("round={} {}", math::floor(2.9), math::ceil(2.1));
    println!("round2={} {}", math::round(2.5), math::round(-2.5));
    println!("trunc={} {} {}", math::trunc(-2.9), math::fract(2.25), math::fract(-2.25));
    println!("abs={} {}", math::abs(-3.5), math::fabs(3.5));
    println!("sign={} {} {}", math::signum(5.0), math::signum(-5.0), math::signum(0.0));
    println!("fmod={} {} {}", math::fmod(7.0, 3.0), math::remainder(7.0, 3.0), math::fmod(-7.0, 3.0));
    println!("copysign={} {}", math::copysign(2.0, -1.0), math::copysign(-2.0, 1.0));
    println!("fma={}", math::fma(2.0, 3.0, 4.0));
    println!("minmax={} {} {}", math::min(3.0, 2.0), math::max(3.0, 2.0), math::max(math::pow(-1.0, 0.5), 4.0));
    println!("clamp={} {} {}", math::clamp(5.0, 0.0, 3.0), math::clamp(-5.0, 0.0, 3.0), math::clamp(2.0, 0.0, 3.0));
    println!("angle={}", close(math::deg_to_rad(180.0), math::PI) && close(math::rad_to_deg(math::PI), 180.0) && close(math::to_radians(90.0), math::FRAC_PI_2) && close(math::to_degrees(math::FRAC_PI_2), 90.0));
    let inf = math::pow(10.0, 400.0);
    let nan = math::pow(-1.0, 0.5);
    println!("predicates={}", math::is_nan(nan) && !math::is_nan(1.0) && math::is_infinite(inf) && !math::is_infinite(1.0) && math::is_finite(1.0) && !math::is_finite(inf) && !math::is_finite(nan));
    println!("approx={}", math::approx_eq(1.0, 1.0 + 1e-12) && !math::approx_eq(1.0, 1.1) && !math::approx_eq(nan, nan) && math::approx_eq_f32(1.0f32, 1.0f32 + 1e-7f32) && !math::approx_eq_f32(1.0f32, 1.1f32));
    println!("epsilon={}", math::EPSILON_F64 > 0.0 && math::EPSILON_F32 > 0.0f32);
}
"#,
        )],
        &[
            "consts=true",
            "consts2=true",
            "consts3=true",
            "bounds=true",
            "trig=true",
            "trig2=true",
            "inverse=true",
            "hyper=true",
            "exp=true",
            "log=true",
            "power=true",
            "round=2 3",
            "round2=3 -3",
            "trunc=-2 0.25 -0.25",
            "abs=3.5 3.5",
            "sign=1 -1 0",
            "fmod=1 1 -1",
            "copysign=-2 2",
            "fma=10",
            "minmax=2 3 4",
            "clamp=3 0 2",
            "angle=true",
            "predicates=true",
            "approx=true",
            "epsilon=true",
        ],
    );
}

#[test]
fn drop_flags_partial_and_conditional_moves_run() {
    expect_run_leak_check(
        "drop_flags_partial",
        &[(
            "root.fe",
            r#"
struct Inner {
    name: String,
}
extend Inner with Drop {
    fn drop(&mut self) {
        println!("drop {}", self.name);
    }
}
struct Outer {
    a: Inner,
    b: String,
    n: i32,
}
enum E {
    A(Inner),
    B(String),
}
fn maybe_move(name: &str, flag: bool) {
    let item = Inner { name: String::from(name) };
    if flag {
        let taken = item;
        println!("taken {}", taken.name);
    }
    println!("after {}", flag);
}
fn main() {
    let mut u = Outer { a: Inner { name: String::from("A") }, b: String::from("B"), n: 1 };
    let moved_b = u.b;
    println!("moved_b={} n={}", moved_b, u.n);
    u.b = String::from("B2");
    println!("reinit n={}", u.n);

    let mut v = Outer { a: Inner { name: String::from("V") }, b: String::from("W"), n: 2 };
    if true {
        let taken = v.a;
        println!("taken_v={}", taken.name);
    }
    v.b = String::from("W2");

    let mut w = Outer { a: Inner { name: String::from("W") }, b: String::from("X"), n: 3 };
    if false {
        let taken = w.a;
        println!("never={}", taken.name);
    }
    println!("w_n={}", w.n);

    let p = Outer { a: Inner { name: String::from("P") }, b: String::from("Q"), n: 4 };
    when p {
        Outer { a, b, .. } => println!("pat={} {}", a.name, b),
    }

    let e = E::A(Inner { name: String::from("E") });
    when e {
        E::A(inner) => println!("enum={}", inner.name),
        E::B(text) => println!("enum_b={}", text),
    }

    let mut r = Outer { a: Inner { name: String::from("R") }, b: String::from("S"), n: 5 };
    let old = r.a;
    drop(old);
    r.a = Inner { name: String::from("R2") };
    println!("r_n={}", r.n);

    maybe_move("M", true);
    maybe_move("N", false);
    println!("done");
}
"#,
        )],
        &[
            "moved_b=B n=1",
            "reinit n=1",
            "taken_v=V",
            "drop V",
            "w_n=3",
            "pat=P Q",
            "drop P",
            "enum=E",
            "drop E",
            "drop R",
            "r_n=5",
            "taken M",
            "drop M",
            "after true",
            "after false",
            "drop N",
            "done",
            "drop R2",
            "drop W",
            "drop A",
        ],
    );
}

#[test]
fn drop_flags_match_drop_types_and_guard_moves_run() {
    expect_run_leak_check(
        "drop_flags_guard",
        &[(
            "root.fe",
            r#"
struct Tracked {
    name: String,
    other: String,
}
extend Tracked with Drop {
    fn drop(&mut self) {
        println!("drop tracked {}", self.name);
    }
}
fn take_owned(s: String) -> bool {
    println!("take {}", s);
    true
}
fn main() {
    let t = Tracked { name: String::from("T"), other: String::from("O") };
    when t {
        Tracked { other, .. } => println!("moved {}", other),
    }
    let s = String::from("g");
    when Some(1) {
        Some(_) if take_owned(s) => println!("arm"),
        _ => println!("other"),
    }
    when Some(String::from("b")) {
        Some(bound) if take_owned(bound) => println!("bound_arm"),
        _ => println!("none"),
    }
    println!("done");
}
"#,
        )],
        &[
            "moved O",
            "drop tracked T",
            "take g",
            "arm",
            "take b",
            "bound_arm",
            "done",
        ],
    );
}

#[test]
fn nll_field_precise_and_lifetime_run() {
    expect_run_leak_check(
        "nll_lifetimes",
        &[(
            "root.fe",
            r#"
struct Pair {
    a: String,
    b: String,
}
struct User {
    name: String,
    id: i32,
}
extend User {
    fn name(&self) -> &str {
        self.name.as_str()
    }
    fn name_explicit<'a>(&'a self) -> &'a str {
        self.name.as_str()
    }
}
fn first<'a>(x: &'a str, y: &'a str) -> &'a str {
    x
}
fn pick<'a, 'b>(x: &'a str, y: &'b str) -> &'a str {
    x
}
fn id<'a>(x: &'a str) -> &'a str {
    x
}
fn label() -> &'static str {
    "ok"
}
fn main() {
    let mut v = 1;
    let r = &v;
    println!("r={}", r);
    v = 2;
    println!("v={}", v);

    let mut r2 = &v;
    r2 = &v;
    println!("r2={}", *r2);
    v = 3;

    let mut p = Pair { a: String::from("left"), b: String::from("right") };
    let ra = &p.a;
    p.b.push_str("!");
    println!("p_b={} ra={}", p.b, ra);
    let rb = &mut p.b;
    rb.push('?');
    println!("rb={}", rb);
    p.a.push_str("-");
    println!("p_a={} rb2={}", p.a, rb);

    let mut u = User { name: String::from("ada"), id: 1 };
    println!("u={} {} {}", u.name(), u.name_explicit(), u.id);
    println!("first={} pick={} label={}", first("x", "y"), pick("a", "b"), label());

    let mut s = String::from("base");
    let rr = id(s.as_str());
    println!("rr={}", rr);
    s = String::from("new");
    println!("s={}", s);
}
"#,
        )],
        &[
            "r=1",
            "v=2",
            "r2=2",
            "p_b=right! ra=left",
            "rb=right!?",
            "p_a=left- rb2=right!?",
            "u=ada ada 1",
            "first=x pick=a label=ok",
            "rr=base",
            "s=new",
        ],
    );
}

#[test]
fn nll_rejects_mutation_while_borrow_live() {
    expect_error(
        "nll_live_borrow",
        &[(
            "root.fe",
            r#"
fn main() {
    let mut v = 1;
    let r = &v;
    v = 2;
    println!("{}", r);
}
"#,
        )],
        "while it is borrowed",
    );
}

#[test]
fn nll_rejects_field_borrow_overlap() {
    expect_error(
        "nll_field_overlap",
        &[(
            "root.fe",
            r#"
struct S {
    a: i32,
    b: i32,
}
fn main() {
    let mut s = S { a: 1, b: 2 };
    let ma = &mut s.a;
    let bad = &s.a;
    println!("{} {}", ma, bad);
}
"#,
        )],
        "borrowed",
    );
}

#[test]
fn nll_rejects_call_borrow_mutation() {
    expect_error(
        "nll_call_borrow",
        &[(
            "root.fe",
            r#"
fn id<'a>(x: &'a str) -> &'a str {
    x
}
fn main() {
    let mut s = String::from("base");
    let r = id(s.as_str());
    s = String::from("new");
    println!("{}", r);
}
"#,
        )],
        "while it is borrowed",
    );
}

#[test]
fn lifetime_rejects_local_reference_return() {
    expect_error(
        "lifetime_local",
        &[(
            "root.fe",
            r#"
fn bad() -> &str {
    let s = String::from("x");
    s.as_str()
}
fn main() {
    println!("{}", bad());
}
"#,
        )],
        "cannot return reference to local",
    );
}

#[test]
fn lifetime_rejects_local_slice_return() {
    expect_error(
        "lifetime_local_slice_temp",
        &[(
            "root.fe",
            r#"
use std::marshal;
fn names() -> &[u16] {
    marshal::utf8_to_utf16("Iron").as_slice()
}
fn main() {
    println!("{}", names().len());
}
"#,
        )],
        "cannot return reference to local",
    );
    expect_error(
        "lifetime_local_slice_vec",
        &[(
            "root.fe",
            r#"
fn local_vec() -> &[i32] {
    let values = vec![1, 2];
    values.as_slice()
}
fn main() {
    println!("{}", local_vec().len());
}
"#,
        )],
        "cannot return reference to local",
    );
}

#[test]
fn slice_lifetimes_run() {
    expect_run_leak_check(
        "slice_lifetimes",
        &[(
            "root.fe",
            r#"
use std::marshal;

fn passthrough<'a>(values: &'a [u16]) -> &'a [u16] {
    values
}

fn main() {
    let class_name = marshal::utf8_to_utf16("IronWin32\0").as_slice();
    let copy = passthrough(class_name);
    println!("len={} first={} copy={}", class_name.len(), class_name[0], copy.len());
}
"#,
        )],
        &["len=10 first=73 copy=10"],
    );
}

#[test]
fn lifetime_rejects_mismatch_and_unknown() {
    expect_error(
        "lifetime_mismatch",
        &[(
            "root.fe",
            r#"
fn bad<'a, 'b>(x: &'a str, y: &'b str) -> &'a str {
    y
}
fn main() {
    println!("{}", bad("a", "b"));
}
"#,
        )],
        "lifetime mismatch",
    );
    expect_error(
        "lifetime_undeclared",
        &[(
            "root.fe",
            r#"
fn bad(x: &'a str) -> &'a str {
    x
}
fn main() {
    println!("{}", bad("a"));
}
"#,
        )],
        "undeclared lifetime",
    );
    expect_error(
        "lifetime_missing",
        &[(
            "root.fe",
            r#"
fn bad(x: &str, y: &str) -> &str {
    x
}
fn main() {
    println!("{}", bad("a", "b"));
}
"#,
        )],
        "missing lifetime specifier",
    );
}

#[test]
fn rejects_borrow_conflict() {
    expect_error(
        "borrow",
        &[(
            "root.fe",
            r#"
fn main() {
    let mut value = 10;
    let first = &value;
    let second = &mut value;
    println!("{} {}", first, second);
}
"#,
        )],
        "cannot borrow",
    );
}

#[test]
fn rejects_private_item_import() {
    expect_error(
        "privacy",
        &[
            ("root.fe", "mod secret;\nuse secret::hidden;\nfn main() { hidden(); }\n"),
            ("secret.fe", "fn hidden() {}\n"),
        ],
        "is private",
    );
}

#[test]
fn ownership_drops_owned_values_without_leaks() {
    if !c_compiler_available() {
        eprintln!("skipping leak check: no C compiler available");
        return;
    }
    let dir = project(
        "leaks",
        &[(
            "root.fe",
            r#"
enum Item {
    Empty,
    Text(String),
    Named { label: String, tags: Vec<String> },
}

fn describe(item: Item) -> String {
    when item {
        Item::Empty => String::from("empty"),
        Item::Text(text) => text,
        Item::Named { label, tags } => format!("{} ({} tags)", label, tags.len()),
    }
}

fn main() {
    let mut words: Vec<String> = Vec::new();
    words.push(String::from("alpha"));
    words.push(String::from("beta"));
    let mut map: HashMap<String, i32> = HashMap::new();
    map.insert(String::from("k1"), words.len() as i32);
    map.insert(String::from("k2"), 2);
    println!("len = {}", map.get(String::from("k1")).unwrap());
    let mut buckets: HashMap<i32, Vec<String>> = HashMap::new();
    buckets.insert(1, words);
    buckets.insert(2, vec![String::from("gamma")]);
    println!("buckets = {}", buckets.len());

    let text = describe(Item::Text(String::from("hello")));
    println!("{}", text);
    println!("{}", describe(Item::Named {
        label: String::from("x"),
        tags: vec![String::from("t1"), String::from("t2")],
    }));

    let mut s = String::from("a");
    s = format!("{}b", s);
    s.push_str("c");
    println!("{}", s);

    let mut count = 0;
    for _ in 0..3 {
        let temp = format!("item {}", count);
        println!("{}", temp);
        count += 1;
    }
}
"#,
        )],
    );
    let output = std::process::Command::new(bin())
        .args(["root.fe", "--run", "--leak-check"])
        .current_dir(&dir)
        .env("IRON_LEAK_VERBOSE", "1")
        .output()
        .expect("failed to run ironc");
    assert!(
        output.status.success(),
        "leak test failed\nstdout:\n{}\nstderr:\n{}",
        stdout(&output),
        stderr(&output)
    );
    let err = stderr(&output);
    assert!(
        err.contains("leak check passed"),
        "expected a clean leak check, got:\n{}\nstdout:\n{}",
        err,
        stdout(&output)
    );
    let out = stdout(&output);
    assert!(out.contains("len = 2"), "{}", out);
    assert!(out.contains("buckets = 2"), "{}", out);
    assert!(out.contains("hello"), "{}", out);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn custom_drop_and_explicit_drop_work() {
    expect_run_leak_check(
        "custom_drop",
        &[(
            "root.fe",
            r#"struct Tracked {
    name: String,
}

extend Tracked with Drop {
    fn drop(&mut self) {
        println!("drop {}", self.name);
    }
}

struct Wrapper {
    name: String,
    inner: Tracked,
}

extend Wrapper with Drop {
    fn drop(&mut self) {
        println!("wrap {}", self.name);
    }
}

fn make() -> Tracked {
    Tracked { name: String::from("temp") }
}

fn main() {
    let a = Tracked { name: String::from("a") };
    {
        let b = Tracked { name: String::from("b") };
    }
    let mut c = Tracked { name: String::from("c") };
    c = Tracked { name: String::from("c2") };
    let d = Wrapper {
        name: String::from("w"),
        inner: Tracked { name: String::from("inner") },
    };
    drop(a);
    drop(make());
    let e = Tracked { name: String::from("e") };
    let f = e;
    let items = vec![
        Tracked { name: String::from("v1") },
        Tracked { name: String::from("v2") },
    ];
    drop(items);
    println!("end {}", f.name);
}
"#,
        )],
        &[
            "drop b",
            "drop c",
            "drop a",
            "drop temp",
            "drop v1",
            "drop v2",
            "end e",
            "drop e",
            "wrap w",
            "drop inner",
            "drop c2",
        ],
    );
}

#[test]
fn discarded_and_temporary_owned_values_do_not_leak() {
    expect_run_leak_check(
        "discard_temps",
        &[(
            "root.fe",
            r#"fn make_string() -> String {
    String::from("hello")
}

fn make_vec() -> Vec<String> {
    vec![String::from("a"), String::from("b")]
}

fn greet(s: &str) -> usize {
    s.len()
}

fn main() {
    make_string();
    let _ = make_string();
    let mut map: HashMap<String, String> = HashMap::new();
    map.insert(String::from("k"), String::from("v"));
    let mut map2: HashMap<i32, String> = HashMap::new();
    map2.insert(1, String::from("old"));
    map2.insert(1, String::from("new"));
    println!("{} {}", map.len(), map2.len());
    println!("{} {}", make_vec().len(), make_string().len());
    println!("{}", make_string() == "hello");
    assert_eq!(make_string(), "hello");
    println!("{}", greet(make_string()));
    let borrowed = &make_string();
    println!("{}", borrowed.len());
    let text: &str = make_string();
    println!("{}", text);
    println!("{}", (if true { String::from("if") } else { String::from("else") }).len());
    for item in &make_vec() {
        println!("{}", item);
    }
    let v = vec![String::from("x")];
    for n in vec![1, 2, 3] {
        println!("{}", n + v.len() as i32);
    }
}
"#,
        )],
        &[
            "1 1",
            "2 5",
            "true",
            "5",
            "5",
            "hello",
            "2",
            "a",
            "b",
            "2",
            "3",
            "4",
        ],
    );
}

#[test]
fn guards_borrowed_match_struct_update_and_rest_drop() {
    expect_run_leak_check(
        "memory_ownership_patterns",
        &[(
            "root.fe",
            r#"struct User {
    name: String,
    age: i32,
    tag: String,
}

struct Pair {
    a: String,
    b: String,
}

fn main() {
    let old = User {
        name: String::from("old"),
        age: 1,
        tag: String::from("t"),
    };
    let updated = User {
        name: String::from("new"),
        ..old
    };
    println!("{} {} {}", updated.name, updated.age, updated.tag);
    let source = User {
        name: String::from("A"),
        age: 2,
        tag: String::from("x"),
    };
    let moved = User { age: 3, ..source };
    println!("{} {} {}", moved.name, moved.age, moved.tag);

    let value = Some(String::from("hi"));
    when value {
        Some(s) if s.len() == 1 => println!("one {}", s),
        Some(s) if s.len() == 2 => println!("two {}", s),
        Some(s) => println!("other {}", s),
        None => println!("none"),
    }
    let borrowed = Some(String::from("hello"));
    when &borrowed {
        Some(s) if s.len() > 3 => println!("borrowed {}", s),
        Some(s) => println!("short {}", s),
        None => println!("none"),
    }
    println!("{}", borrowed.unwrap());
    let copy = Some(5);
    when &copy {
        Some(n) => println!("copy {}", n + 1),
        None => println!("none"),
    }
    let pair = Pair {
        a: String::from("keep"),
        b: String::from("dropped"),
    };
    let Pair { a, .. } = pair;
    println!("{}", a);
}
"#,
        )],
        &[
            "new 1 t",
            "A 3 x",
            "two hi",
            "borrowed hello",
            "hello",
            "copy 6",
            "keep",
        ],
    );
}

#[test]
fn memory_manager_error_cases() {
    expect_error(
        "drop_bad_signature",
        &[(
            "root.fe",
            "struct Foo { x: i32 }\nextend Foo with Drop {\n    fn drop(&self) {}\n}\nfn main() {}\n",
        )],
        "`Drop::drop` must have the signature `fn drop(&mut self)`",
    );
    expect_error(
        "drop_missing_method",
        &[(
            "root.fe",
            "struct Foo { x: i32 }\nextend Foo with Drop {}\nfn main() {}\n",
        )],
        "must define `fn drop(&mut self)`",
    );
    expect_error(
        "drop_direct_call",
        &[(
            "root.fe",
            "struct Foo { x: i32 }\nextend Foo with Drop {\n    fn drop(&mut self) {}\n}\nfn main() {\n    let f = Foo { x: 1 };\n    f.drop();\n}\n",
        )],
        "cannot be called directly",
    );
    expect_error(
        "drop_use_after_drop",
        &[(
            "root.fe",
            "struct Foo { name: String }\nfn main() {\n    let f = Foo { name: String::from(\"x\") };\n    drop(f);\n    println!(\"{}\", f.name);\n}\n",
        )],
        "use of moved value",
    );
    expect_error(
        "drop_struct_update",
        &[(
            "root.fe",
            "struct Foo { name: String, age: i32 }\nextend Foo with Drop {\n    fn drop(&mut self) {}\n}\nfn main() {\n    let a = Foo { name: String::from(\"a\"), age: 1 };\n    let b = Foo { age: 2, ..a };\n}\n",
        )],
        "struct update syntax on a type that implements `Drop`",
    );
}

#[test]
fn check_cache_rechecks_changed_sources() {
    let dir = project(
        "check_cache",
        &[(
            "root.fe",
            "fn main() {\n    let value: i32 = 1;\n    println!(\"{}\", value);\n}\n",
        )],
    );
    let first = ironc(&dir, &["root.fe", "--check"]);
    assert!(
        first.status.success(),
        "first check failed\nstdout:\n{}\nstderr:\n{}",
        stdout(&first),
        stderr(&first)
    );
    assert!(stdout(&first).contains("cache miss"));
    let cached = ironc(&dir, &["root.fe", "--check"]);
    assert!(
        cached.status.success(),
        "cached check failed\nstdout:\n{}\nstderr:\n{}",
        stdout(&cached),
        stderr(&cached)
    );
    assert!(stdout(&cached).contains("cache hit"));
    std::fs::write(
        dir.join("root.fe"),
        "fn main() {\n    let s = String::from(\"x\");\n    drop(s);\n    println!(\"{}\", s);\n}\n",
    )
    .unwrap();
    let broken = ironc(&dir, &["root.fe", "--check"]);
    assert!(
        !broken.status.success(),
        "cached check did not recheck changed source"
    );
    assert!(stderr(&broken).contains("use of moved value"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn module_paths_resolve_mod_files() {
    if !c_compiler_available() {
        eprintln!("skipping module path test: no C compiler available");
        return;
    }
    let dir = project(
        "module_paths",
        &[
            ("root.fe", "mod greeting;\n\nfn main() {\n    greeting::hello();\n}\n"),
            ("libs/greeting.fe", "pub fn hello() {\n    println!(\"from search path\");\n}\n"),
        ],
    );
    // Without the search path, compilation fails.
    let failed = ironc(&dir, &["root.fe", "--check"]);
    assert!(!failed.status.success());
    assert!(stderr(&failed).contains("could not find module `greeting`"));
    // With `--module-path`, the module is found and runs.
    let output = ironc(
        &dir,
        &["root.fe", "--module-path", "libs", "--run"],
    );
    assert!(
        output.status.success(),
        "module path build failed:\n{}\n{}",
        stdout(&output),
        stderr(&output)
    );
    assert!(stdout(&output).contains("from search path"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn c_interop_headers_and_c_strings() {
    expect_run(
        "c_interop",
        &[(
            "root.fe",
            r#"
extern "C" {
    fn abs(value: c_int) -> c_int;
    fn strlen(text: *const c_char) -> c_size_t;
}

extern "C" fn exported_add(a: c_int, b: c_int) -> c_int {
    a + b
}

fn main() {
    let n = unsafe { abs(-7) };
    println!("abs = {}", n);
    let len = unsafe { strlen(c"hello") };
    println!("len = {}", len);
    println!("add = {}", exported_add(2, 3));
}
"#,
        )],
        "abs = 7",
    );
}

#[test]
fn c_interop_variadic_functions() {
    expect_run(
        "c_varargs",
        &[(
            "root.fe",
            r#"
extern "C" {
    fn printf(format: *const c_char, ...) -> c_int;
}

fn main() {
    unsafe { printf(c"varargs %d %lld\n", 7, 9 as i64); }
}
"#,
        )],
        "varargs 7 9",
    );
}

#[test]
fn user_defined_macros_run() {
    expect_run(
        "user_macros",
        &[(
            "root.fe",
            r#"macro square(x) {
    x * x
}

macro max(a, b) {
    if a > b { a } else { b }
}

macro bump_then_double(x) {
    let x = x + 1;
    x * 2
}

macro unwrap_or(opt, fallback) {
    when opt {
        Some(v) => v,
        None => fallback,
    }
}

fn inc(x: i32) -> i32 {
    x + 1
}

macro apply(f, x) {
    f(x)
}

macro push_and_len(v, item) {
    v.push(item);
    v.len()
}

fn main() {
    let a = square!(3 + 1);
    let b = max!(a, 10);
    let c = bump_then_double!(4);
    let d = unwrap_or!(Some(7), 0);
    let none: Option<i32> = None;
    let e = unwrap_or!(none, 9);
    let f = apply!(inc, c);
    let mut v = vec![1, 2];
    let n = push_and_len!(v, 3);
    println!("{} {} {} {} {} {} {} {:?}", a, b, c, d, e, f, n, v);
}
"#,
        )],
        "16 16 10 7 9 11 3 [1, 2, 3]",
    );
}

#[test]
fn builds_static_and_shared_libraries() {
    if !c_compiler_available() {
        eprintln!("skipping `builds_static_and_shared_libraries`: no C compiler available");
        return;
    }
    let dir = project(
        "libraries",
        &[(
            "mathlib.fe",
            r#"
extern "C" fn iron_add(a: c_int, b: c_int) -> c_int {
    a + b
}
"#,
        )],
    );
    for kind in ["static", "shared"] {
        let output = ironc(&dir, &["mathlib.fe", "--library", kind]);
        assert!(
            output.status.success(),
            "library `{}` failed\nstdout:\n{}\nstderr:\n{}",
            kind,
            stdout(&output),
            stderr(&output)
        );
        let path = match kind {
            "static" => {
                if cfg!(windows) {
                    dir.join("mathlib.lib")
                } else {
                    dir.join("libmathlib.a")
                }
            }
            _ => {
                if cfg!(windows) {
                    dir.join("mathlib.dll")
                } else if cfg!(target_os = "macos") {
                    dir.join("libmathlib.dylib")
                } else {
                    dir.join("libmathlib.so")
                }
            }
        };
        assert!(path.is_file(), "missing {}", path.display());
        assert!(std::fs::metadata(&path).unwrap().len() > 0);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn emit_header_generates_c_api_declarations() {
    let dir = project(
        "emit_header",
        &[(
            "root.fe",
            r#"
pub extern "C" fn exported_add(a: c_int, b: c_int) -> c_int {
    a + b
}

extern "C" fn exported_scale(value: f64, factor: f32) -> f64 {
    value * factor as f64
}

fn main() {}
"#,
        )],
    );
    let explicit = ironc(&dir, &["root.fe", "--check", "--emit-header", "api.h"]);
    assert!(
        explicit.status.success(),
        "explicit header generation failed\nstdout:\n{}\nstderr:\n{}",
        stdout(&explicit),
        stderr(&explicit)
    );
    let header_path = dir.join("api.h");
    let header = std::fs::read_to_string(&header_path).unwrap_or_default();
    assert!(
        header.contains("#ifndef IRON_API_H") && header.contains("#define IRON_API_H"),
        "missing include guard:\n{}",
        header
    );
    assert!(header.contains("#include \"ironrt.h\""), "{}", header);
    assert!(
        header.contains("int32_t exported_add(int32_t a, int32_t b);"),
        "missing exported_add prototype:\n{}",
        header
    );
    assert!(
        header.contains("double exported_scale(double value, float factor);"),
        "missing exported_scale prototype:\n{}",
        header
    );
    assert!(header.contains("#ifdef __cplusplus"), "{}", header);

    let automatic = ironc(&dir, &["root.fe", "--check", "--emit-header"]);
    assert!(
        automatic.status.success(),
        "automatic header generation failed\nstdout:\n{}\nstderr:\n{}",
        stdout(&automatic),
        stderr(&automatic)
    );
    let auto_name = format!(
        "{}.h",
        dir.file_name().unwrap().to_string_lossy()
    );
    assert!(dir.join(auto_name).is_file());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn user_defined_macros_are_hygienic() {
    expect_error(
        "macro_hygiene",
        &[(
            "root.fe",
            r#"macro capture() {
    hidden
}

fn main() {
    let hidden = 42;
    let _ = capture!();
}
"#,
        )],
        "hidden",
    );
    expect_run(
        "macro_hygiene_args",
        &[(
            "root.fe",
            r#"macro inc(x) {
    x + 1
}

fn main() {
    let hidden = 41;
    println!("{}", inc!(hidden));
}
"#,
        )],
        "42",
    );
}

#[test]
fn user_defined_macros_cross_module() {
    expect_run(
        "user_macros_modules",
        &[
            (
                "root.fe",
                r#"mod math2;
use math2::{plus_one, quad, Pair, pair_sum};

fn main() {
    let p = Pair { a: 10, b: 5 };
    let s = pair_sum!(p);
    let n = plus_one!(quad!(s));
    let m = math2::inner::wrap_add!(n, 1);
    println!("{} {} {}", s, n, m);
}
"#,
            ),
            (
                "math2.fe",
                r#"fn inc(x: i32) -> i32 {
    x + 1
}

pub fn twice(x: i32) -> i32 {
    x * 2
}

pub macro plus_one(x) {
    inc(x)
}

pub macro quad(x) {
    twice(twice(x))
}

pub struct Pair {
    pub a: i32,
    pub b: i32,
}

pub macro pair_sum(p) {
    p.a + p.b
}

pub mod inner {
    pub macro wrap_add(a, b) {
        a + b
    }
}
"#,
            ),
        ],
        "15 61 62",
    );
}

#[test]
fn macro_rules_token_tree_macros_run() {
    expect_run_leak_check(
        "macro_rules",
        &[(
            "root.fe",
            r#"
macro_rules! square {
    ($x:expr) => { $x * $x };
}

macro_rules! add {
    ($a:expr, $b:expr) => { $a + $b };
}

macro_rules! pick {
    (zero) => { 10 };
    ($x:expr) => { $x + 1 };
}

macro_rules! pair_sum {
    (($a:expr, $b:expr)) => { $a + $b };
}

fn main() {
    println!("{}", square!(3 + 1));
    println!("{}", add!(2, 5));
    println!("{}", pick!(zero));
    println!("{}", pick!(4));
    println!("{}", pair_sum!((6, 7)));
}
"#,
        )],
        &["16", "7", "10", "5", "13"],
    );
}

#[test]
fn macro_rules_repetition_runs() {
    expect_run_leak_check(
        "macro_rules_rep",
        &[(
            "root.fe",
            r#"
macro_rules! add_all {
    ($($x:expr),*) => { 0 $(+ $x)* };
}

macro_rules! add_some {
    ($($x:expr),+) => { 0 $(+ $x)* };
}

macro_rules! count_semis {
    ($($name:ident);*) => { 0 $(+ { let $name = 2; $name })* };
}

macro_rules! let_sum {
    ($($name:ident = $value:expr),*) => {
        0 $(+ { let $name = $value; $name })*
    };
}

macro_rules! nested_sum {
    ($($($x:expr),*);*) => { 0 $($(+ $x)*)* };
}

fn main() {
    println!("{}", add_all!());
    println!("{}", add_all!(1, 2, 3));
    println!("{}", add_some!(4, 5));
    println!("{}", count_semis!(a; b; c));
    println!("{}", let_sum!(x = 7, y = 8));
    println!("{}", nested_sum!(1, 2; 3, 4));
}
"#,
        )],
        &["0", "6", "9", "6", "15", "10"],
    );
}

#[test]
fn user_defined_macro_errors() {
    expect_error(
        "macro_arity",
        &[(
            "root.fe",
            "macro add2(x, y) {\n    x + y\n}\n\nfn main() {\n    let _ = add2!(1);\n}\n",
        )],
        "macro `add2!` expects 2 arguments, found 1",
    );
    expect_error(
        "macro_recursive",
        &[(
            "root.fe",
            "macro bad(x) {\n    bad!(x)\n}\n\nfn main() {\n    let _ = bad!(1);\n}\n",
        )],
        "recursive macro expansion of `bad!`",
    );
    expect_error(
        "macro_duplicate",
        &[(
            "root.fe",
            "macro dup(x, x) {\n    x\n}\n\nfn main() {\n    let _ = dup!(1, 2);\n}\n",
        )],
        "duplicate parameter `x`",
    );
    expect_error(
        "macro_unknown",
        &[("root.fe", "fn main() {\n    nope!(1);\n}\n")],
        "unknown macro `nope!`",
    );
    expect_error(
        "macro_rep_outside",
        &[(
            "root.fe",
            "macro_rules! bad {\n    ($($x:expr),*) => { $x };\n}\n\nfn main() {\n    let _ = bad!(1, 2);\n}\n",
        )],
        "used outside repetition",
    );
}

#[test]
fn analyzer_server_diagnostics_and_intellisense() {
    let dir = project(
        "analyzer",
        &[(
            "root.fe",
            r#"
struct Point {
    x: i32,
    y: i32,
}

extend Point {
    fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }
    fn sum(&self) -> i32 {
        self.x + self.y
    }
}

enum Shape {
    Circle(f64),
    Rect { w: f64, h: f64 },
}

fn add(a: i32, b: i32) -> i32 {
    a + b
}

fn main() {
    let p = Point::new(1, 2);
    let mut total: i32 = p.sum();
    total = add(total, 10);
    println!("{}", total);
}
"#,
        )],
    );
    let root = dir.join("root.fe");
    let text = std::fs::read_to_string(&root).unwrap();
    let server = env!("CARGO_BIN_EXE_ironc");

    let jstr = |s: &str| {
        s.replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n")
            .replace('\r', "\\r")
    };
    let root_json = jstr(&root.display().to_string());
    let body_json = jstr(&text);

    // Analyze: no diagnostics, hovers for variables/methods/fields, calls with signatures.
    let analyze_req = format!(
        "{{\"id\":1,\"method\":\"analyze\",\"root\":\"{}\",\"file\":\"{}\",\"text\":\"{}\",\"overrides\":{{}}}}\n",
        root_json, root_json, body_json
    );
    let output = run_analyzer(server, &[&analyze_req]);
    assert!(output.contains("\"diagnostics\":[]"), "{}", output);
    assert!(output.contains("\"ok\":true"), "{}", output);
    assert!(
        output.contains("\"title\":\"fn add(a: i32, b: i32) -> i32\""),
        "missing function hover: {}",
        output
    );
    assert!(
        output.contains("\"title\":\"a: i32\""),
        "missing variable hover: {}",
        output
    );
    assert!(
        output.contains("\"name\":\"sum\""),
        "missing method call info: {}",
        output
    );
    assert!(
        output.contains("\"members\""),
        "missing members: {}",
        output
    );

    // Type error diagnostics point at the right line.
    let bad_text = text.replace("total = add(total, 10);", "total = \"oops\";");
    let bad_req = format!(
        "{{\"id\":2,\"method\":\"analyze\",\"root\":\"{}\",\"file\":\"{}\",\"text\":\"{}\",\"overrides\":{{}}}}\n",
        root_json,
        root_json,
        jstr(&bad_text)
    );
    let bad_out = run_analyzer(server, &[&bad_req]);
    assert!(
        bad_out.contains("\"severity\":\"error\""),
        "expected type error: {}",
        bad_out
    );
    assert!(
        bad_out.contains("\"source\":\"ironc\""),
        "expected compiler diagnostic: {}",
        bad_out
    );

    // Completion after `.` returns fields and methods for the receiver type.
    let dot_text = format!("{}\nfn extra() {{\n    let p = Point::new(1, 2);\n    let q = p.\n}}\n", text);
    let dot_line = dot_text.lines().count() - 1; // line of `    let q = p.` (1-based)
    let dot_req = format!(
        "{{\"id\":3,\"method\":\"complete\",\"root\":\"{}\",\"file\":\"{}\",\"text\":\"{}\",\"line\":{},\"column\":15,\"overrides\":{{}}}}\n",
        root_json,
        root_json,
        jstr(&dot_text),
        dot_line
    );
    let dot_out = run_analyzer(server, &[&dot_req]);
    assert!(dot_out.contains("\"label\":\"sum\""), "missing method completion: {}", dot_out);
    assert!(dot_out.contains("\"label\":\"x\""), "missing field completion: {}", dot_out);

    // Completion after `::` returns enum variants.
    let enum_text = format!("{}\nfn extra() {{\n    let s = Shape::\n}}\n", text);
    let enum_line = enum_text.lines().count() - 1;
    let enum_req = format!(
        "{{\"id\":4,\"method\":\"complete\",\"root\":\"{}\",\"file\":\"{}\",\"text\":\"{}\",\"line\":{},\"column\":20,\"overrides\":{{}}}}\n",
        root_json,
        root_json,
        jstr(&enum_text),
        enum_line
    );
    let enum_out = run_analyzer(server, &[&enum_req]);
    assert!(enum_out.contains("\"label\":\"Circle\""), "missing variant completion: {}", enum_out);
    assert!(enum_out.contains("\"label\":\"Rect\""), "missing variant completion: {}", enum_out);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn analyzer_completion_for_chained_receivers_and_builtins() {
    let dir = project(
        "analyzer_completion_advanced",
        &[(
            "root.fe",
            r#"
struct Inner {
    value: i32,
}

struct Outer {
    inner: Inner,
}

fn make_outer() -> Outer {
    Outer { inner: Inner { value: 7 } }
}
"#,
        )],
    );
    let root = dir.join("root.fe");
    let server = env!("CARGO_BIN_EXE_ironc");
    let jstr = |s: &str| {
        s.replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n")
            .replace('\r', "\\r")
    };
    let root_json = jstr(&root.display().to_string());
    let make_text = |x_line: &str, y_line: &str, z_line: &str| -> String {
        format!(
            "{}\nfn main() {{\n    let o = Outer {{ inner: Inner {{ value: 3 }} }};\n    {}\n    {}\n    {}\n}}\n",
            std::fs::read_to_string(&root).unwrap(),
            x_line,
            y_line,
            z_line
        )
    };
    let completion_req = |id: u32, text: &str, needle: &str| -> String {
        let lines: Vec<&str> = text.lines().collect();
        let idx = lines
            .iter()
            .position(|line| line.contains(needle))
            .unwrap_or_else(|| panic!("missing line containing {}", needle));
        let line = lines[idx];
        let byte_col = line.find(needle).unwrap() + needle.len();
        let col = line[..byte_col].chars().count() as u32 + 1;
        format!(
            "{{\"id\":{},\"method\":\"complete\",\"root\":\"{}\",\"file\":\"{}\",\"text\":\"{}\",\"line\":{},\"column\":{},\"overrides\":{{}}}}\n",
            id,
            root_json,
            root_json,
            jstr(text),
            idx as u32 + 1,
            col
        )
    };
    let first_text = make_text(
        "let x = o.inner.",
        "let y = make_outer().inner.value;",
        "let z = String::from(\"ok\");",
    );
    let second_text = make_text(
        "let x = o.inner.value;",
        "let y = make_outer().inner.",
        "let z = String::from(\"ok\");",
    );
    let third_text = make_text(
        "let x = o.inner.value;",
        "let y = make_outer().inner.value;",
        "let z = String::",
    );
    let fourth_text = make_text(
        "let x = o.inner.va",
        "let y = make_outer().inner.value;",
        "let z = String::from(\"ok\");",
    );
    let requests = [
        completion_req(1, &first_text, "let x = o.inner."),
        completion_req(2, &second_text, "let y = make_outer().inner."),
        completion_req(3, &third_text, "let z = String::"),
        completion_req(4, &fourth_text, "let x = o.inner.va"),
    ];
    let refs: Vec<&str> = requests.iter().map(|s| s.as_str()).collect();
    let output = run_analyzer(server, &refs);
    let lines: Vec<&str> = output.lines().collect();
    assert_eq!(lines.len(), requests.len(), "output:\n{}", output);
    assert!(
        lines[0].contains("\"label\":\"value\""),
        "missing field completion for field chain: {}",
        lines[0]
    );
    assert!(
        lines[1].contains("\"label\":\"value\""),
        "missing field completion for call chain: {}",
        lines[1]
    );
    for label in ["from", "new", "with_capacity"] {
        assert!(
            lines[2].contains(&format!("\"label\":\"{}\"", label)),
            "missing String::{} completion: {}",
            label,
            lines[2]
        );
    }
    assert!(
        lines[3].contains("\"label\":\"value\""),
        "missing prefixed member completion: {}",
        lines[3]
    );
    let _ = std::fs::remove_dir_all(&dir);
}
#[test]
fn analyzer_completion_lists_new_syntax_keywords() {
    let dir = project(
        "analyzer_keywords",
        &[("root.fe", "fn main() {\n}\n")],
    );
    let root = dir.join("root.fe");
    let server = env!("CARGO_BIN_EXE_ironc");
    let jstr = |s: &str| {
        s.replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n")
            .replace('\r', "\\r")
    };
    let root_json = jstr(&root.display().to_string());
    let req = |id: u32, prefix: &str, text: &str| -> String {
        let line = 2u32;
        let col = "    let z = ".chars().count() as u32 + prefix.chars().count() as u32 + 1;
        format!(
            "{{\"id\":{},\"method\":\"complete\",\"root\":\"{}\",\"file\":\"{}\",\"text\":\"{}\",\"line\":{},\"column\":{},\"overrides\":{{}}}}\n",
            id,
            root_json,
            root_json,
            jstr(text),
            line,
            col
        )
    };
    let when_text = "fn main() {\n    let z = wh\n}\n";
    let extend_text = "fn main() {\n    let z = ex\n}\n";
    let with_text = "fn main() {\n    let z = with\n}\n";
    let requests = [
        req(1, "wh", when_text),
        req(2, "ex", extend_text),
        req(3, "with", with_text),
    ];
    let refs: Vec<&str> = requests.iter().map(|s| s.as_str()).collect();
    let output = run_analyzer(server, &refs);
    let lines: Vec<&str> = output.lines().collect();
    assert_eq!(lines.len(), requests.len(), "output:\n{}", output);
    assert!(lines[0].contains("\"label\":\"when\""), "{}", lines[0]);
    assert!(lines[1].contains("\"label\":\"extend\""), "{}", lines[1]);
    assert!(lines[2].contains("\"label\":\"with\""), "{}", lines[2]);
    assert!(!output.contains("\"label\":\"match\""), "{}", output);
    assert!(!output.contains("\"label\":\"impl\""), "{}", output);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn analyzer_references_rename_and_semantic_tokens() {
    let text = "fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\nfn main() {\n    let result = add(1, 2);\n    let copy = result + 1;\n    println!(\"{}\", copy);\n}\n";
    let dir = project("analyzer_refactor", &[("root.fe", text)]);
    let root = dir.join("root.fe");
    let server = env!("CARGO_BIN_EXE_ironc");
    let jstr = |s: &str| {
        s.replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n")
            .replace('\r', "\\r")
    };
    let root_json = jstr(&root.display().to_string());
    let body = jstr(text);
    let req = |id: u32, method: &str, extra: &str| {
        format!(
            "{{\"id\":{},\"method\":\"{}\",\"root\":\"{}\",\"file\":\"{}\",\"text\":\"{}\",\"overrides\":{{}}{}}}\n",
            id, method, root_json, root_json, body, extra
        )
    };
    let refs_req = req(1, "references", ",\"line\":6,\"column\":16");
    let prep_req = req(2, "prepareRename", ",\"line\":6,\"column\":16");
    let rename_req = req(
        3,
        "rename",
        ",\"line\":6,\"column\":16,\"newName\":\"total\"",
    );
    let sem_req = req(4, "semanticTokens", "");
    let requests = [refs_req, prep_req, rename_req, sem_req];
    let refs: Vec<&str> = requests.iter().map(|s| s.as_str()).collect();
    let output = run_analyzer(server, &refs);
    let lines: Vec<&str> = output.lines().collect();
    assert_eq!(lines.len(), requests.len(), "output:\n{}", output);
    assert!(
        lines[0].contains("\"line\":5,\"column\":9")
            && lines[0].contains("\"line\":6,\"column\":16"),
        "missing references: {}",
        lines[0]
    );
    assert!(
        lines[1].contains("\"line\":6,\"column\":16")
            && lines[1].contains("\"name\":\"result\""),
        "bad prepareRename: {}",
        lines[1]
    );
    assert!(
        lines[2].contains("\"newText\":\"total\"")
            && lines[2].contains("\"line\":5,\"column\":9")
            && lines[2].contains("\"line\":6,\"column\":16"),
        "missing rename edits: {}",
        lines[2]
    );
    assert!(
        lines[3].contains("\"type\":\"keyword\""),
        "missing keyword semantic tokens: {}",
        lines[3]
    );
    assert!(
        lines[3].contains("\"type\":\"function\""),
        "missing function semantic tokens: {}",
        lines[3]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn lsp_adapter_basic_protocol() {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let dir = project(
        "lsp_basic",
        &[(
            "root.fe",
            "fn add(a: i32, b: i32) -> i32 { a + b }\nfn main() { let x = add(1, 2); println!(\"{}\", x); }\n",
        )],
    );
    let root = dir.join("root.fe");
    let text = std::fs::read_to_string(&root).unwrap();
    let uri = format!("file:///{}", root.display().to_string().replace('\\', "/"));
    let messages = [
        format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{{\"rootUri\":{},\"capabilities\":{{}}}}}}",
            serde_json_quote(&format!("file:///{}", dir.display().to_string().replace('\\', "/")))
        ),
        "{\"jsonrpc\":\"2.0\",\"method\":\"initialized\",\"params\":{}}".to_string(),
        format!(
            "{{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/didOpen\",\"params\":{{\"textDocument\":{{\"uri\":{},\"languageId\":\"iron\",\"version\":1,\"text\":{}}}}}}}",
            serde_json_quote(&uri),
            serde_json_quote(&text)
        ),
        format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"textDocument/semanticTokens/full\",\"params\":{{\"textDocument\":{{\"uri\":{}}}}}}}",
            serde_json_quote(&uri)
        ),
        format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"textDocument/formatting\",\"params\":{{\"textDocument\":{{\"uri\":{}}},\"options\":{{\"tabSize\":4,\"insertSpaces\":true}}}}}}",
            serde_json_quote(&uri)
        ),
        format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"textDocument/references\",\"params\":{{\"textDocument\":{{\"uri\":{}}},\"position\":{{\"line\":1,\"character\":22}},\"context\":{{\"includeDeclaration\":true}}}}}}",
            serde_json_quote(&uri)
        ),
        format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":5,\"method\":\"textDocument/documentSymbol\",\"params\":{{\"textDocument\":{{\"uri\":{}}}}}}}",
            serde_json_quote(&uri)
        ),
        "{\"jsonrpc\":\"2.0\",\"id\":6,\"method\":\"workspace/symbol\",\"params\":{\"query\":\"add\"}}".to_string(),
        "{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"shutdown\",\"params\":null}".to_string(),
        "{\"jsonrpc\":\"2.0\",\"method\":\"exit\",\"params\":null}".to_string(),
    ];
    let mut child = Command::new(env!("CARGO_BIN_EXE_ironlsp"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn ironlsp");
    {
        let stdin = child.stdin.as_mut().unwrap();
        for msg in &messages {
            write!(stdin, "Content-Length: {}\r\n\r\n{}", msg.len(), msg).unwrap();
        }
    }
    drop(child.stdin.take());
    let output = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("capabilities"), "stdout:\n{}", stdout);
    assert!(stdout.contains("publishDiagnostics"), "stdout:\n{}", stdout);
    assert!(stdout.contains("\"data\""), "stdout:\n{}", stdout);
    assert!(stdout.contains("\"newText\""), "stdout:\n{}", stdout);
    assert!(stdout.contains("\"uri\""), "stdout:\n{}", stdout);
    assert!(
        stdout.contains("\"selectionRange\"") && stdout.contains("\"name\":\"add\""),
        "missing document symbols:\n{}",
        stdout
    );
    assert!(
        stdout.contains("\"containerName\":\"crate\""),
        "missing workspace symbols:\n{}",
        stdout
    );
    assert!(output.status.success(), "stderr:\n{}", String::from_utf8_lossy(&output.stderr));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn lsp_incremental_sync_and_code_actions() {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let dir = project(
        "lsp_incremental",
        &[(
            "root.fe",
            "fn main() {\n    let mut x = 1;\n    let unused = 2;\n    println!(\"{}\", x);\n}\n",
        )],
    );
    let root = dir.join("root.fe");
    let text = std::fs::read_to_string(&root).unwrap();
    let uri = format!("file:///{}", root.display().to_string().replace('\\', "/"));
    let root_uri = format!("file:///{}", dir.display().to_string().replace('\\', "/"));
    let messages = [
        format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{{\"rootUri\":{},\"capabilities\":{{}}}}}}",
            serde_json_quote(&root_uri)
        ),
        "{\"jsonrpc\":\"2.0\",\"method\":\"initialized\",\"params\":{}}".to_string(),
        format!(
            "{{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/didOpen\",\"params\":{{\"textDocument\":{{\"uri\":{},\"languageId\":\"iron\",\"version\":1,\"text\":{}}}}}}}",
            serde_json_quote(&uri),
            serde_json_quote(&text)
        ),
        format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"textDocument/codeAction\",\"params\":{{\"textDocument\":{{\"uri\":{}}},\"range\":{{\"start\":{{\"line\":0,\"character\":0}},\"end\":{{\"line\":5,\"character\":0}}}},\"context\":{{\"diagnostics\":[]}}}}}}",
            serde_json_quote(&uri)
        ),
        format!(
            "{{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/didChange\",\"params\":{{\"textDocument\":{{\"uri\":{},\"version\":2}},\"contentChanges\":[{{\"range\":{{\"start\":{{\"line\":1,\"character\":8}},\"end\":{{\"line\":1,\"character\":12}}}},\"text\":\"\"}},{{\"range\":{{\"start\":{{\"line\":2,\"character\":8}},\"end\":{{\"line\":2,\"character\":14}}}},\"text\":\"_unused\"}}]}}}}",
            serde_json_quote(&uri)
        ),
        format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"textDocument/codeAction\",\"params\":{{\"textDocument\":{{\"uri\":{}}},\"range\":{{\"start\":{{\"line\":0,\"character\":0}},\"end\":{{\"line\":5,\"character\":0}}}},\"context\":{{\"diagnostics\":[]}}}}}}",
            serde_json_quote(&uri)
        ),
        "{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"shutdown\",\"params\":null}".to_string(),
        "{\"jsonrpc\":\"2.0\",\"method\":\"exit\",\"params\":null}".to_string(),
    ];
    let mut child = Command::new(env!("CARGO_BIN_EXE_ironlsp"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn ironlsp");
    {
        let stdin = child.stdin.as_mut().unwrap();
        for msg in &messages {
            write!(stdin, "Content-Length: {}\r\n\r\n{}", msg.len(), msg).unwrap();
        }
    }
    drop(child.stdin.take());
    let output = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "stderr:\n{}", String::from_utf8_lossy(&output.stderr));
    assert!(
        stdout.contains("\"change\":2"),
        "missing incremental sync capability:\n{}",
        stdout
    );
    assert!(
        stdout.contains("Remove unnecessary `mut`"),
        "missing unused_mut quick fix:\n{}",
        stdout
    );
    assert!(
        stdout.contains("Prefix unused binding with `_`")
            && stdout.contains("_unused"),
        "missing unused_variable quick fix:\n{}",
        stdout
    );
    assert!(
        stdout.contains("\"id\":3,\"result\":[]"),
        "incremental edits did not clear diagnostics/actions:\n{}",
        stdout
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn lsp_call_hierarchy() {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let dir = project(
        "lsp_calls",
        &[(
            "root.fe",
            "fn helper(x: i32) -> i32 { x + 1 }\nfn caller() -> i32 { helper(1) + helper(2) }\nfn main() { println!(\"{}\", caller()); }\n",
        )],
    );
    let root = dir.join("root.fe");
    let text = std::fs::read_to_string(&root).unwrap();
    let uri = format!("file:///{}", root.display().to_string().replace('\\', "/"));
    let root_uri = format!("file:///{}", dir.display().to_string().replace('\\', "/"));
    let helper_item = format!(
        "{{\"name\":\"helper\",\"kind\":12,\"uri\":{},\"range\":{{\"start\":{{\"line\":0,\"character\":0}},\"end\":{{\"line\":0,\"character\":33}}}},\"selectionRange\":{{\"start\":{{\"line\":0,\"character\":3}},\"end\":{{\"line\":0,\"character\":9}}}},\"detail\":\"\"}}",
        serde_json_quote(&uri)
    );
    let caller_item = format!(
        "{{\"name\":\"caller\",\"kind\":12,\"uri\":{},\"range\":{{\"start\":{{\"line\":1,\"character\":0}},\"end\":{{\"line\":1,\"character\":43}}}},\"selectionRange\":{{\"start\":{{\"line\":1,\"character\":3}},\"end\":{{\"line\":1,\"character\":9}}}},\"detail\":\"\"}}",
        serde_json_quote(&uri)
    );
    let messages = [
        format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{{\"rootUri\":{},\"capabilities\":{{}}}}}}",
            serde_json_quote(&root_uri)
        ),
        "{\"jsonrpc\":\"2.0\",\"method\":\"initialized\",\"params\":{}}".to_string(),
        format!(
            "{{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/didOpen\",\"params\":{{\"textDocument\":{{\"uri\":{},\"languageId\":\"iron\",\"version\":1,\"text\":{}}}}}}}",
            serde_json_quote(&uri),
            serde_json_quote(&text)
        ),
        format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"textDocument/prepareCallHierarchy\",\"params\":{{\"textDocument\":{{\"uri\":{}}},\"position\":{{\"line\":0,\"character\":4}}}}}}",
            serde_json_quote(&uri)
        ),
        format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"callHierarchy/incomingCalls\",\"params\":{{\"item\":{}}}}}",
            helper_item
        ),
        format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"callHierarchy/outgoingCalls\",\"params\":{{\"item\":{}}}}}",
            caller_item
        ),
        "{\"jsonrpc\":\"2.0\",\"id\":5,\"method\":\"shutdown\",\"params\":null}".to_string(),
        "{\"jsonrpc\":\"2.0\",\"method\":\"exit\",\"params\":null}".to_string(),
    ];
    let mut child = Command::new(env!("CARGO_BIN_EXE_ironlsp"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn ironlsp");
    {
        let stdin = child.stdin.as_mut().unwrap();
        for msg in &messages {
            write!(stdin, "Content-Length: {}\r\n\r\n{}", msg.len(), msg).unwrap();
        }
    }
    drop(child.stdin.take());
    let output = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "stderr:\n{}", String::from_utf8_lossy(&output.stderr));
    assert!(
        stdout.contains("\"callHierarchyProvider\":true"),
        "missing call hierarchy capability:\n{}",
        stdout
    );
    assert!(
        stdout.contains("\"id\":2,\"result\":{\"name\":\"helper\""),
        "prepareCallHierarchy failed:\n{}",
        stdout
    );
    assert!(
        stdout.contains("\"name\":\"caller\"") && stdout.contains("\"fromRanges\""),
        "incomingCalls failed:\n{}",
        stdout
    );
    assert!(
        stdout.contains("\"id\":4,\"result\":[{\"to\":{\"name\":\"helper\""),
        "outgoingCalls failed:\n{}",
        stdout
    );
    let _ = std::fs::remove_dir_all(&dir);
}

fn serde_json_quote(s: &str) -> String {
    ironc::json::quote(s)
}

#[test]
fn analyzer_module_paths_work() {
    let dir = project(
        "analyzer_module_paths",
        &[
            (
                "root.fe",
                "mod shared;\nuse shared::answer;\nfn main() {\n    println!(\"{}\", answer());\n}\n",
            ),
            ("libs/shared.fe", "pub fn answer() -> i32 { 42 }\n"),
        ],
    );
    let root = dir.join("root.fe");
    let libs = dir.join("libs");
    let text = std::fs::read_to_string(&root).unwrap();
    let server = env!("CARGO_BIN_EXE_ironc");
    let jstr = |s: &str| {
        s.replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n")
            .replace('\r', "\\r")
    };
    let root_json = jstr(&root.display().to_string());
    let body_json = jstr(&text);
    let libs_json = jstr(&libs.display().to_string());
    let request = format!(
        "{{\"id\":1,\"method\":\"analyze\",\"root\":\"{}\",\"file\":\"{}\",\"text\":\"{}\",\"overrides\":{{}},\"modulePaths\":[\"{}\"]}}\n",
        root_json, root_json, body_json, libs_json
    );
    let output = run_analyzer(server, &[&request]);
    assert!(
        output.contains("\"ok\":true"),
        "expected analysis with module path to succeed: {}",
        output
    );
    assert!(
        output.contains("\"diagnostics\":[]"),
        "expected no diagnostics with module path: {}",
        output
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn analyzer_go_to_definition() {
    let dir = project(
        "analyzer_def",
        &[
            (
                "root.fe",
                r#"mod user;
use user::{Point, add, Color, ORIGIN_X};

fn main() {
    let p = Point { x: 10, y: 20 };
    let total = add(p.sum(), ORIGIN_X);
    let c = Color::Rgb { r: 1, g: 2 };
    let q = p.x;
    let mut n = 5;
    n = n + total;
    let _ = q;
    let _ = c;
}
"#,
            ),
            (
                "user.fe",
                r#"pub struct Point {
    pub x: i32,
    pub y: i32,
}

pub fn add(a: i32, b: i32) -> i32 {
    a + b
}

extend Point {
    pub fn sum(self) -> i32 {
        self.x + self.y
    }
}

pub enum Color {
    Rgb { r: i32, g: i32 },
    Named(str),
}

pub const ORIGIN_X: i32 = 0;
"#,
            ),
        ],
    );
    let root = dir.join("root.fe");
    let user = dir.join("user.fe");
    let text = std::fs::read_to_string(&root).unwrap();
    let server = env!("CARGO_BIN_EXE_ironc");
    let jstr = |s: &str| {
        s.replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n")
            .replace('\r', "\\r")
    };
    let root_json = jstr(&root.display().to_string());
    let body_json = jstr(&text);
    let user_name = jstr(&user.display().to_string());

    let def = |id: u32, line: u32, column: u32| -> String {
        format!(
            "{{\"id\":{},\"method\":\"definition\",\"root\":\"{}\",\"file\":\"{}\",\"text\":\"{}\",\"line\":{},\"column\":{},\"overrides\":{{}}}}\n",
            id, root_json, root_json, body_json, line, column
        )
    };
    let requests = [
        // (line, column, expected line, column, expected file needle)
        def(1, 2, 16),  // `Point` in use -> user.fe struct Point
        def(2, 6, 17),  // `add` call -> user.fe fn add
        def(3, 6, 21),  // `p` usage -> local `p` declaration in root.fe
        def(4, 6, 23),  // `p.sum()` -> user.fe extend method sum
        def(5, 5, 13),  // `Point { .. }` -> user.fe struct Point
        def(6, 8, 15),  // `p.x` -> user.fe struct field x
        def(7, 7, 20),  // `Color::Rgb` -> user.fe enum variant Rgb
        def(8, 7, 26),  // `Rgb { r: .. }` -> user.fe variant field r
        def(9, 7, 13),  // `Color` -> user.fe enum Color
        def(10, 6, 30), // `ORIGIN_X` -> user.fe const ORIGIN_X
        def(11, 2, 9),  // `user` in use -> user.fe module file
        def(12, 5, 11), // whitespace -> no location
        def(13, 5, 9),  // local `p` declaration -> itself
        def(14, 1, 5),  // `mod user;` declaration -> user.fe module file
    ];
    let refs: Vec<&str> = requests.iter().map(|s| s.as_str()).collect();
    let output = run_analyzer(server, &refs);
    let lines: Vec<&str> = output.lines().collect();
    assert_eq!(lines.len(), requests.len(), "output:\n{}", output);
    let expect_loc = |idx: usize, file_needle: &str, line: u32, col: u32| {
        let line_out = lines[idx];
        assert!(
            line_out.contains("\"location\":{")
                && line_out.contains(file_needle)
                && line_out.contains(&format!("\"line\":{},\"column\":{}", line, col)),
            "request {}: expected {}:{}:{}, got {}",
            idx + 1,
            file_needle,
            line,
            col,
            line_out
        );
    };
    expect_loc(0, "user.fe", 1, 12);
    expect_loc(1, "user.fe", 6, 8);
    expect_loc(2, "root.fe", 5, 9);
    expect_loc(3, "user.fe", 11, 12);
    expect_loc(4, "user.fe", 1, 12);
    expect_loc(5, "user.fe", 2, 9);
    expect_loc(6, "user.fe", 17, 5);
    expect_loc(7, "user.fe", 17, 11);
    expect_loc(8, "user.fe", 16, 10);
    expect_loc(9, "user.fe", 21, 11);
    expect_loc(10, "user.fe", 1, 1);
    assert!(
        lines[11].contains("\"location\":null"),
        "expected null location for whitespace, got {}",
        lines[11]
    );
    expect_loc(12, "root.fe", 5, 9);
    expect_loc(13, "user.fe", 1, 1);
    let _ = user_name;
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn analyzer_macro_definition_hover_and_completion() {
    let dir = project(
        "analyzer_macro",
        &[(
            "root.fe",
            r#"macro square(x) {
    x * x
}

pub macro twice(x) {
    x + x
}

fn main() {
    let a = square!(3 + 1);
    let b = twice!(a);
    println!("{} {}", a, b);
}

pub mod inner {
    pub macro triple(x) {
        x * 3
    }

    pub fn use_triple(v: i32) -> i32 {
        triple!(v)
    }
}
"#,
        )],
    );
    let root = dir.join("root.fe");
    let text = std::fs::read_to_string(&root).unwrap();
    let server = env!("CARGO_BIN_EXE_ironc");
    let jstr = |s: &str| {
        s.replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n")
            .replace('\r', "\\r")
    };
    let root_json = jstr(&root.display().to_string());
    let body_json = jstr(&text);
    let analyze_req = format!(
        "{{\"id\":1,\"method\":\"analyze\",\"root\":\"{}\",\"file\":\"{}\",\"text\":\"{}\",\"overrides\":{{}}}}\n",
        root_json, root_json, body_json
    );
    let def = |id: u32, line: u32, column: u32| -> String {
        format!(
            "{{\"id\":{},\"method\":\"definition\",\"root\":\"{}\",\"file\":\"{}\",\"text\":\"{}\",\"line\":{},\"column\":{},\"overrides\":{{}}}}\n",
            id, root_json, root_json, body_json, line, column
        )
    };
    let requests = [
        analyze_req.clone(),
        def(2, 10, 14), // square! call -> macro square declaration (line 1, col 7)
        def(3, 11, 14), // twice! call -> macro twice declaration (line 5, col 11)
        def(4, 1, 8),   // declaration self-definition
        def(5, 21, 10), // triple! inside inline module -> declaration (line 16, col 15)
    ];
    let refs: Vec<&str> = requests.iter().map(|s| s.as_str()).collect();
    let output = run_analyzer(server, &refs);
    let lines: Vec<&str> = output.lines().collect();
    assert_eq!(lines.len(), requests.len(), "output:\n{}", output);
    let analyze_line = lines[0];
    assert!(analyze_line.contains("\"ok\":true"), "{}", analyze_line);
    assert!(
        analyze_line.contains("\"title\":\"macro square!(x)\""),
        "missing macro hover: {}",
        analyze_line
    );
    assert!(
        analyze_line.contains("\"title\":\"macro twice!(x)\""),
        "missing pub macro hover: {}",
        analyze_line
    );
    assert!(
        analyze_line.contains("\"label\":\"square!\""),
        "missing macro completion item: {}",
        analyze_line
    );
    assert!(
        lines[1].contains("\"line\":1,\"column\":7"),
        "expected square macro declaration, got {}",
        lines[1]
    );
    assert!(
        lines[2].contains("\"line\":5,\"column\":11"),
        "expected twice macro declaration, got {}",
        lines[2]
    );
    assert!(
        lines[3].contains("\"line\":1,\"column\":7"),
        "expected macro self-definition, got {}",
        lines[3]
    );
    assert!(
        lines[4].contains("\"line\":16,\"column\":15"),
        "expected inline-module macro declaration, got {}",
        lines[4]
    );

    // Completion offers user macros with the trailing `!`.
    let comp_text = format!("{}\nfn extra() {{\n    let z = squ\n}}\n", text);
    let comp_line = comp_text
        .lines()
        .position(|l| l.contains("let z = squ"))
        .unwrap() as u32
        + 1;
    let comp_req = format!(
        "{{\"id\":6,\"method\":\"complete\",\"root\":\"{}\",\"file\":\"{}\",\"text\":\"{}\",\"line\":{},\"column\":16,\"overrides\":{{}}}}\n",
        root_json,
        root_json,
        jstr(&comp_text),
        comp_line
    );
    let comp_out = run_analyzer(server, &[&comp_req]);
    assert!(
        comp_out.contains("\"label\":\"square!\""),
        "missing macro completion: {}",
        comp_out
    );
    let _ = std::fs::remove_dir_all(&dir);
}

fn run_analyzer(server: &str, requests: &[&str]) -> String {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut child = Command::new(server)
        .arg("--analyze-server")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to start analyzer server");
    {
        let stdin = child.stdin.as_mut().expect("stdin");
        for req in requests {
            stdin.write_all(req.as_bytes()).unwrap();
        }
    }
    drop(child.stdin.take());
    let output = child.wait_with_output().expect("analyzer output");
    String::from_utf8_lossy(&output.stdout).to_string()
}

#[test]
fn linter_reports_issues_as_json() {
    let dir = project(
        "lint",
        &[(
            "root.fe",
            "fn main() {\n    let unused = 1;\n    let mut fixed = 2;\n    println!(\"{}\", fixed);\n}\n",
        )],
    );
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_ironlint"))
        .args(["--json", "root.fe"])
        .current_dir(&dir)
        .output()
        .expect("failed to run ironlint");
    assert!(output.status.success());
    let out = stdout(&output);
    assert!(out.contains("\"code\":\"unused_variable\""), "{}", out);
    assert!(out.contains("\"code\":\"unused_mut\""), "{}", out);
    assert!(out.contains("\"line\":2"), "{}", out);
    let _ = std::fs::remove_dir_all(&dir);
}



#[test]
fn async_await_runs_tasks_and_returns_values() {
    let files = &[(
        "root.fe",
        r#"use std::async::{sleep, yield_now, block_on};

async fn add(a: i32, b: i32) -> i32 {
    yield_now().await;
    sleep(10).await;
    a + b
}

async fn early(flag: bool) -> i32 {
    if flag {
        sleep(2).await;
        return 9;
    }
    sleep(2).await;
    0
}

async fn greet(name: String) -> String {
    sleep(5).await;
    let mut out = String::from("hello ");
    out.push_str(name.as_str());
    out
}

async fn ignored_result() -> String {
    sleep(3).await;
    String::from("dropped with its future")
}

fn main() {
    let first = add(20, 22);
    let second = greet(String::from("iron"));
    let unused = ignored_result();
    let sum = block_on(first);
    let text = block_on(second);
    println!("{} {}", sum, text.as_str());
    println!("{} {} {}", block_on(add(1, 2)), block_on(early(true)), block_on(early(false)));
}
"#,
    )];
    expect_run_leak_check(
        "async_basic",
        files,
        &["42 hello iron", "3 9 0"],
    );
}

#[test]
fn await_outside_async_is_rejected() {
    let files = &[(
        "root.fe",
        r#"use std::async::block_on;

async fn value() -> i32 { 7 }

fn main() {
    let f = value();
    println!("{}", f.await);
}
"#,
    )];
    expect_error("await_outside_async", files, "only allowed inside `async`");
}

#[test]
fn crypto_hashing_encoding_and_random() {
    let files = &[(
        "root.fe",
        r#"use std::crypto;

fn main() {
    let empty: Vec<u8> = Vec::new();
    let abc = "abc".as_bytes();
    println!("{}", crypto::sha256_hex(empty.as_slice()));
    println!("{}", crypto::sha256_hex(abc.as_slice()));
    println!("{}", crypto::sha1_hex(abc.as_slice()));
    println!("{}", crypto::md5_hex(abc.as_slice()));
    println!("{}", crypto::sha512_hex(abc.as_slice()));
    println!("{}", crypto::hmac_sha256_hex("key".as_bytes().as_slice(), "The quick brown fox jumps over the lazy dog".as_bytes().as_slice()));
    println!("{}", crypto::hmac_sha256_text_hex("key", "The quick brown fox jumps over the lazy dog"));
    println!("{}", crypto::pbkdf2_sha256_hex("password".as_bytes().as_slice(), "salt".as_bytes().as_slice(), 2, 32));

    let data = "foobar".as_bytes();
    let encoded = crypto::base64_encode(data.as_slice());
    println!("b64={}", encoded.as_str());
    when crypto::base64_decode(encoded.as_str()) {
        Result::Ok(decoded) => println!("b64back={}", crypto::hex_encode(decoded.as_slice())),
        Result::Err(_) => println!("b64back=err"),
    }
    when crypto::hex_decode("49726f6e") {
        Result::Ok(decoded) => println!("hexback={}", crypto::hex_encode(decoded.as_slice())),
        Result::Err(_) => println!("hexback=err"),
    }
    let mut url: Vec<u8> = Vec::new();
    url.push(251);
    url.push(255);
    let u = crypto::base64url_encode(url.as_slice());
    println!("url={}", u.as_str());
    when crypto::base64url_decode(u.as_str()) {
        Result::Ok(decoded) => println!("urlback={}", crypto::hex_encode(decoded.as_slice())),
        Result::Err(_) => println!("urlback=err"),
    }
    when crypto::hex_decode("zz") {
        Result::Ok(_) => println!("badhex=ok"),
        Result::Err(_) => println!("badhex=err"),
    }
    when crypto::base64_decode("!!!") {
        Result::Ok(_) => println!("badb64=ok"),
        Result::Err(_) => println!("badb64=err"),
    }
    let eq = crypto::constant_time_eq(abc.as_slice(), abc.as_slice());
    let ne = crypto::constant_time_eq(abc.as_slice(), empty.as_slice());
    println!("ct={} {}", eq, ne);
    when crypto::random_bytes(16) {
        Result::Ok(b) => println!("randlen={}", b.len()),
        Result::Err(_) => println!("randlen=err"),
    }
    when crypto::random_hex(8) {
        Result::Ok(h) => println!("randhex={}", h.len()),
        Result::Err(_) => println!("randhex=err"),
    }
}
"#,
    )];
    expect_run_leak_check(
        "crypto_basic",
        files,
        &[
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            "a9993e364706816aba3e25717850c26c9cd0d89d",
            "900150983cd24fb0d6963f7d28e17f72",
            "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f",
            "f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8",
            "f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8",
            "ae4d0c95af6b46d32d0adff928f06dd02a303f8ef3c251dfd6e2d85a95474c43",
            "b64=Zm9vYmFy",
            "b64back=666f6f626172",
            "hexback=49726f6e",
            "url=-_8",
            "urlback=fbff",
            "badhex=err",
            "badb64=err",
            "ct=true false",
            "randlen=16",
            "randhex=16",
        ],
    );
}

#[test]
fn regex_matching_captures_and_replacement() {
    let files = &[(
        "root.fe",
        r#"use std::regex::{Regex, CASE_INSENSITIVE, DOTALL, MULTILINE};

fn main() {
    let re = Regex::new("\\d+").unwrap();
    when re.find("abc123def45") {
        Option::Some(m) => println!("find={} {} [{}]", m.start, m.end, m.text("abc123def45")),
        Option::None => println!("find=none"),
    }
    let matches = re.find_all("abc123def45");
    print!("all=");
    for m in &matches {
        print!("[{}]", m.text("abc123def45"));
    }
    println!(" count={}", re.count("abc123def45"));

    let pair = Regex::new("(\\w+)=(\\w+)").unwrap();
    let caps = pair.captures("key=value rest").unwrap();
    println!("c0={} c1={} c2={} total={}", caps.group(0, "key=value rest").unwrap(), caps.group(1, "key=value rest").unwrap(), caps.group(2, "key=value rest").unwrap(), caps.len());
    let span1 = caps.span(1).unwrap();
    println!("span1={}..{}", span1.start, span1.end);

    let lines = Regex::with_flags("^(foo|bar)$", MULTILINE).unwrap();
    let lm = lines.find_all("x\nfoo\nbar");
    print!("lines=");
    for m in &lm {
        print!("[{}]", m.text("x\nfoo\nbar"));
    }
    println!("");

    let greedy = Regex::new("a+").unwrap();
    let lazy = Regex::new("a+?").unwrap();
    println!("greedy={} lazy={}", greedy.find("aaaa").unwrap().text("aaaa"), lazy.find("aaaa").unwrap().text("aaaa"));
    let bounded = Regex::new("a{2,3}").unwrap();
    let bounded_lazy = Regex::new("a{2,3}?").unwrap();
    println!("bounded={} bounded_lazy={}", bounded.find("aaaaa").unwrap().text("aaaaa"), bounded_lazy.find("aaaaa").unwrap().text("aaaaa"));
    let cls = Regex::new("[a-c]+").unwrap();
    println!("cls={}", cls.find("xxabcabzz").unwrap().text("xxabcabzz"));
    let neg = Regex::new("[^0-9]+").unwrap();
    println!("neg={}", neg.find("12abc34").unwrap().text("12abc34"));

    let ci = Regex::with_flags("hello", CASE_INSENSITIVE).unwrap();
    println!("ci={}", ci.find("say HELLO!").unwrap().text("say HELLO!"));
    let dotall = Regex::new("a.b").unwrap();
    let dotall2 = Regex::with_flags("a.b", DOTALL).unwrap();
    println!("dot={} dotall={}", dotall.is_match("a\nb"), dotall2.is_match("a\nb"));

    let back = Regex::new("(\\w)\\1").unwrap();
    let bm = back.find("abccde").unwrap();
    println!("back={} g1={}", bm.text("abccde"), back.captures("abccde").unwrap().group(1, "abccde").unwrap());

    let swap = Regex::new("(\\w+)-(\\w+)").unwrap();
    println!("replace={}", swap.replace("foo-bar baz-qux", "$2:$1").as_str());
    println!("replace_all={}", swap.replace_all("foo-bar baz-qux", "$2:$1").as_str());
    let single = Regex::new("a").unwrap();
    println!("dollar={}", single.replace_all("aa", "[$0$$]").as_str());

    let sep = Regex::new("\\s*,\\s*").unwrap();
    let parts = sep.split("a, b ,c");
    print!("split=");
    for part in &parts {
        print!("<{}>", part.as_str());
    }
    println!("");

    let escaped = std::regex::escape("a.b*c");
    println!("escaped={}", escaped.as_str());
    let lit = Regex::new(escaped.as_str()).unwrap();
    println!("lit={} {}", lit.is_match("a.b*c"), lit.is_match("axb*c"));

    when Regex::new("(") {
        Result::Ok(_) => println!("bad=ok"),
        Result::Err(_) => println!("bad=err"),
    }
    when Regex::new("\\1") {
        Result::Ok(_) => println!("badref=ok"),
        Result::Err(_) => println!("badref=err"),
    }

    let uni = Regex::new("é+").unwrap();
    let um = uni.find("caféé").unwrap();
    println!("uni={} {} len={}", um.text("caféé"), um.start, um.len());
    let dots = Regex::new("..").unwrap();
    let dm = dots.find("aéb").unwrap();
    println!("dots={} len={}", dm.text("aéb"), dm.len());
}
"#,
    )];
    expect_run_leak_check(
        "regex_basic",
        files,
        &[
            "find=3 6 [123]",
            "all=[123][45] count=2",
            "c0=key=value c1=key c2=value total=3",
            "span1=0..3",
            "lines=[foo][bar]",
            "greedy=aaaa lazy=a",
            "bounded=aaa bounded_lazy=aa",
            "cls=abcab",
            "neg=abc",
            "ci=HELLO",
            "dot=false dotall=true",
            "back=cc g1=c",
            "replace=bar:foo baz-qux",
            "replace_all=bar:foo qux:baz",
            "dollar=[a$][a$]",
            "split=<a><b><c>",
            "escaped=a\\.b\\*c",
            "lit=true false",
            "bad=err",
            "badref=err",
            "uni=éé 3 len=4",
            "dots=aé len=3",
        ],
    );
}

#[test]
fn logging_levels_formats_global_and_file_output() {
    let files = &[(
        "root.fe",
        r#"use std::log;
use std::log::{Level, Logger, Output};
use std::fs;
use std::time;

fn main() {
    println!("ts0={}", log::format_timestamp(0));
    println!("ts1={}", log::format_timestamp(1709210096789));
    println!("label={}|{}|{}|{}", Level::Debug.label(), Level::Info.label(), Level::Warn.label(), Level::Error.label());
    println!("rank={} {} {} {}", Level::Debug.rank(), Level::Info.rank(), Level::Warn.rank(), Level::Off.rank());
    let parsed_warn = log::parse_level("WARN").unwrap();
    let parsed_warning = log::parse_level(" warning ").unwrap();
    println!("parse={} {} {}", parsed_warn.as_str(), parsed_warning.as_str(), log::parse_level("bogus").is_none());

    log::set_timestamps(false);
    log::set_level(Level::Info);
    log::set_output(Output::Stdout);
    let global_level = log::level();
    println!("level={}", global_level.as_str());
    let d = log::debug("hidden-debug");
    let i = log::info("hello-info");
    let w = log::logger().with_level(Level::Warn).log(Level::Warn, "explicit-warn");
    println!("results={} {} {}", d, i, w);

    let custom = Logger::new().with_output(Output::Stdout).with_level(Level::Debug).with_timestamps(false).with_target("app");
    custom.debug("debug-msg");
    custom.info("info-msg");
    custom.warn("warn-msg");
    custom.error("error-msg");
    let custom_level = custom.level();
    println!("custom_level={} enabled={} {}", custom_level.as_str(), custom.enabled(Level::Debug), custom.enabled(Level::Off));
    println!("fmt={}", custom.format_line(Level::Error, "boom"));

    log::set_level(Level::Error);
    println!("global_error={} {}", log::info("no"), log::error("yes-err"));
    log::set_level(Level::Off);
    println!("off={} {}", log::error("no-err"), log::enabled(Level::Error));

    let tmp = fs::temp_dir().unwrap();
    let path = format!("{}/iron_log_test_{}.log", tmp.as_str(), time::now_millis());
    let file_logger = Logger::file(path.as_str()).with_level(Level::Warn).with_timestamps(false).with_target("file");
    println!("file_written={} {}", file_logger.info("skip"), file_logger.warn("to-file"));
    let content = fs::read_to_string(path.as_str()).unwrap();
    println!("file_content={}", content.trim());
    let _ = fs::remove_file(path.as_str());

    log::set_output(Output::Stdout);
    log::set_level(Level::Info);
    println!("output_kind={}", log::timestamps());
    log::set_timestamps(true);
    println!("ts_on={}", log::timestamps());
}
"#,
    )];
    expect_run_leak_check(
        "logging_basic",
        files,
        &[
            "ts0=1970-01-01T00:00:00.000Z",
            "ts1=2024-02-29T12:34:56.789Z",
            "label=DEBUG|INFO |WARN |ERROR",
            "rank=0 1 2 4",
            "parse=warn warn true",
            "level=info",
            "INFO  hello-info",
            "WARN  explicit-warn",
            "results=false true true",
            "DEBUG [app] debug-msg",
            "INFO  [app] info-msg",
            "WARN  [app] warn-msg",
            "ERROR [app] error-msg",
            "custom_level=debug enabled=true false",
            "fmt=ERROR [app] boom",
            "ERROR yes-err",
            "global_error=false true",
            "off=false false",
            "file_content=WARN  [file] to-file",
            "ts_on=true",
        ],
    );
}

#[test]
fn cli_parsing_help_subcommands_and_typed_values() {
    let files = &[(
        "root.fe",
        r#"use std::cli;
use std::cli::{Command, ParseOutcome};

fn parse_ok(cmd: &Command, args: &[String]) -> cli::Matches {
    when cmd.parse(args).unwrap() {
        ParseOutcome::Parsed(m) => m,
        ParseOutcome::Help(_) => panic!("unexpected help"),
        ParseOutcome::Version(_) => panic!("unexpected version"),
    }
}

fn parse_err(cmd: &Command, args: &[String]) -> String {
    when cmd.parse(args) {
        Result::Ok(_) => panic!("expected parse error"),
        Result::Err(msg) => msg,
    }
}

fn abs_f64(v: f64) -> f64 {
    if v < 0.0 { -v } else { v }
}

fn main() {
    let cmd = Command::new("tool").about("Demo tool").version("1.2.3")
        .flag("verbose", "v", "Verbose output")
        .flag("quiet", "q", "Quiet output")
        .option("output", "o", "out.txt", "Output path")
        .required_option("config", "c", "Config path")
        .multi_option("include", "I", "Include directory")
        .positional("input", true, "Input file")
        .variadic_positional("extra", "Extra files");

    let a1: Vec<String> = vec![
        "-vq".to_string(),
        "--config=cfg.toml".to_string(),
        "-o".to_string(),
        "result.txt".to_string(),
        "-Iinc1".to_string(),
        "--include".to_string(),
        "inc2".to_string(),
        "--".to_string(),
        "-dash".to_string(),
        "x".to_string(),
    ];
    let m1 = parse_ok(&cmd, a1.as_slice());
    println!("flags={} {} {} count={}", m1.flag("verbose"), m1.flag("quiet"), m1.has_flag("missing"), m1.flag_count("verbose"));
    println!("opts={} {} {}", m1.value("config").unwrap(), m1.value("output").unwrap(), m1.value_or("missing", "fallback"));
    let incs = m1.values("include");
    print!("includes=");
    for v in &incs {
        print!("<{}>", v);
    }
    println!("");
    println!("pos={} extra={}", m1.positional("input").unwrap(), m1.positional_all("extra").len());
    let extras = m1.positional_all("extra");
    println!("extra0={}", extras[0]);
    println!("require_err={}", m1.require_value("missing").is_err());
    println!("cmd={}", m1.command());

    let a2: Vec<String> = vec!["--config".to_string(), "c".to_string(), "in.txt".to_string()];
    let m2 = parse_ok(&cmd, a2.as_slice());
    println!("default_output={} count={}", m2.value("output").unwrap(), m2.flag_count("verbose"));
    let a3: Vec<String> = vec!["-o=foo".to_string(), "--config".to_string(), "c".to_string(), "i".to_string()];
    let m3 = parse_ok(&cmd, a3.as_slice());
    println!("short_eq={}", m3.value("output").unwrap());
    let a4: Vec<String> = vec!["--output".to_string(), "a".to_string(), "--output=b".to_string(), "--config".to_string(), "c".to_string(), "i".to_string()];
    let m4 = parse_ok(&cmd, a4.as_slice());
    println!("last_wins={}", m4.value("output").unwrap());

    let e1: Vec<String> = vec!["--nope".to_string()];
    let e2: Vec<String> = vec!["-z".to_string()];
    let e3: Vec<String> = vec!["--verbose=1".to_string()];
    let e4: Vec<String> = vec!["--config".to_string()];
    let e5: Vec<String> = vec!["in.txt".to_string()];
    let e6: Vec<String> = vec!["--config".to_string(), "c".to_string()];
    println!("err1={}", parse_err(&cmd, e1.as_slice()));
    println!("err2={}", parse_err(&cmd, e2.as_slice()));
    println!("err3={}", parse_err(&cmd, e3.as_slice()));
    println!("err4={}", parse_err(&cmd, e4.as_slice()));
    println!("err5={}", parse_err(&cmd, e5.as_slice()));
    println!("err6={}", parse_err(&cmd, e6.as_slice()));

    let simple = Command::new("simple").positional("a", false, "A");
    let e7: Vec<String> = vec!["x".to_string(), "y".to_string()];
    println!("err7={}", parse_err(&simple, e7.as_slice()));

    let hargs: Vec<String> = vec!["--help".to_string()];
    let help = when cmd.parse(hargs.as_slice()) {
        Result::Ok(ParseOutcome::Help(text)) => text,
        _ => panic!("expected help"),
    };
    println!("help_usage={}", help.contains("Usage: tool [OPTIONS] <input> [extra]..."));
    println!("help_flags={} {} {}", help.contains("-v, --verbose"), help.contains("-c, --config <CONFIG>"), help.contains("[default: out.txt]"));
    println!("help_auto={} {}", help.contains("-h, --help"), help.contains("-V, --version"));
    let hargs2: Vec<String> = vec!["-h".to_string()];
    println!("help_short={}", when cmd.parse(hargs2.as_slice()) { Result::Ok(ParseOutcome::Help(_)) => true, _ => false });
    let vargs: Vec<String> = vec!["--version".to_string()];
    let vtext = when cmd.parse(vargs.as_slice()) {
        Result::Ok(ParseOutcome::Version(text)) => text,
        _ => panic!("expected version"),
    };
    println!("version={}", vtext);
    let vargs2: Vec<String> = vec!["-V".to_string()];
    println!("version_short={}", when cmd.parse(vargs2.as_slice()) { Result::Ok(ParseOutcome::Version(t)) => t.as_str() == "tool 1.2.3", _ => false });

    let build = Command::new("build").about("Build project")
        .flag("release", "r", "Release build")
        .option("jobs", "j", "1", "Jobs")
        .positional("target", false, "Target");
    let clean = Command::new("clean").about("Clean outputs");
    let root = Command::new("tool").flag("verbose", "v", "Verbose")
        .subcommand(build).subcommand(clean);
    let s1: Vec<String> = vec!["-v".to_string(), "build".to_string(), "-r".to_string(), "-j".to_string(), "4".to_string(), "app".to_string()];
    let sm = parse_ok(&root, s1.as_slice());
    println!("sub={} has={} global={}", sm.subcommand(), sm.has_subcommand(), sm.flag("verbose"));
    println!("sub_opts={} {} {}", sm.sub_flag("release"), sm.sub_value("jobs").unwrap(), sm.sub_positional("target").unwrap());
    println!("sub_default={} sub_other={}", sm.sub_value_or("x", "d"), sm.sub_positional_or("missing", "none"));
    let s2: Vec<String> = vec!["clean".to_string()];
    let sm2 = parse_ok(&root, s2.as_slice());
    println!("clean={} rel={}", sm2.subcommand(), sm2.sub_flag("release"));
    let s3: Vec<String> = vec!["nope".to_string()];
    println!("sub_err={}", parse_err(&root, s3.as_slice()));
    let s4: Vec<String> = vec!["build".to_string(), "--help".to_string()];
    let subhelp = when root.parse(s4.as_slice()) { Result::Ok(ParseOutcome::Help(t)) => t, _ => panic!("expected sub help") };
    println!("sub_help={}", subhelp.contains("Usage: build [OPTIONS] [target]"));
    let s5: Vec<String> = vec!["build".to_string(), "--bad".to_string()];
    println!("sub_bad={}", parse_err(&root, s5.as_slice()));

    println!("i64={} {} {} {}", cli::parse_i64("42").unwrap(), cli::parse_i64("-17").unwrap(), cli::parse_i64("+8").unwrap(), cli::parse_i64(" -9223372036854775808 ").unwrap());
    println!("i64max={}", cli::parse_i64("9223372036854775807").unwrap());
    println!("i64err={} {} {} {} {}", cli::parse_i64("9223372036854775808").is_err(), cli::parse_i64("").is_err(), cli::parse_i64("abc").is_err(), cli::parse_i64("1.5").is_err(), cli::parse_i64("+").is_err());
    println!("u64={} {}", cli::parse_u64("18446744073709551615").unwrap(), cli::parse_u64("0").unwrap());
    println!("u64err={} {} {}", cli::parse_u64("-1").is_err(), cli::parse_u64("18446744073709551616").is_err(), cli::parse_u64("").is_err());
    println!("f64={} {} {} {}", cli::parse_f64("3.5").unwrap() == 3.5, cli::parse_f64("-2e3").unwrap() == -2000.0, abs_f64(cli::parse_f64("1.25E-2").unwrap() - 0.0125) < 1e-12, cli::parse_f64(".5").unwrap() == 0.5);
    println!("f64err={} {} {} {}", cli::parse_f64("").is_err(), cli::parse_f64("1e").is_err(), cli::parse_f64("abc").is_err(), cli::parse_f64("1.2.3").is_err());
    println!("bool={} {} {} {}", cli::parse_bool("YES").unwrap(), cli::parse_bool("off").unwrap(), cli::parse_bool("1").unwrap(), cli::parse_bool("0").unwrap());
    println!("boolerr={}", cli::parse_bool("nope").is_err());

    let typed = Command::new("typed").option("count", "c", "10", "").option("flagval", "", "true", "").option("ratio", "", "0.5", "");
    let ta: Vec<String> = vec!["--flagval".to_string(), "no".to_string()];
    let tm = parse_ok(&typed, ta.as_slice());
    println!("typed={} {} {} {} {}", tm.value_i64("count").unwrap().unwrap(), tm.value_i64("absent").unwrap().is_none(), tm.value_bool("flagval").unwrap().unwrap(), abs_f64(tm.value_f64("ratio").unwrap().unwrap() - 0.5) < 1e-12, tm.value_u64("count").unwrap().unwrap());
}
"#,
    )];
    expect_run_leak_check(
        "cli_basic",
        files,
        &[
            "flags=true true false count=1",
            "opts=cfg.toml result.txt fallback",
            "includes=<inc1><inc2>",
            "pos=-dash extra=1",
            "extra0=x",
            "require_err=true",
            "cmd=tool",
            "default_output=out.txt count=0",
            "short_eq=foo",
            "last_wins=b",
            "err1=unknown option `--nope`",
            "err2=unknown option `-z`",
            "err3=option `--verbose` does not take a value",
            "err4=option `--config` requires a value",
            "err5=missing required option `--config`",
            "err6=missing required argument `<input>`",
            "err7=unexpected argument `y`",
            "help_usage=true",
            "help_flags=true true true",
            "help_auto=true true",
            "help_short=true",
            "version=tool 1.2.3",
            "version_short=true",
            "sub=build has=true global=true",
            "sub_opts=true 4 app",
            "sub_default=d sub_other=none",
            "clean=clean rel=false",
            "sub_err=unknown command `nope`",
            "sub_help=true",
            "sub_bad=unknown option `--bad`",
            "i64=42 -17 8 -9223372036854775808",
            "i64max=9223372036854775807",
            "i64err=true true true true true",
            "u64=18446744073709551615 0",
            "u64err=true true true",
            "f64=true true true true",
            "f64err=true true true true",
            "bool=true false true false",
            "boolerr=true",
            "typed=10 true false true 10",
        ],
    );
}

#[test]
fn networking_tcp_udp_resolve_and_errors() {
    let files = &[(
        "root.fe",
        r#"use std::net;
use std::net::{TcpListener, TcpStream, UdpSocket};

fn main() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    println!("listen_ok={} {}", addr.starts_with("127.0.0.1:"), listener.accept_timeout(60).is_err());
    let mut client = TcpStream::connect(addr.as_str()).unwrap();
    let mut server = listener.accept().unwrap();
    println!("addr_match={} {} {}", client.peer_addr().unwrap() == addr, server.local_addr().unwrap() == addr, server.peer_addr().unwrap() == client.local_addr().unwrap());
    client.set_nodelay(true).unwrap();
    client.set_timeout_ms(2000).unwrap();
    client.write_line("hello").unwrap();
    client.write_line("world").unwrap();
    let line1 = server.read_line().unwrap().unwrap();
    let line2 = server.read_line().unwrap().unwrap();
    println!("lines={} {}", line1, line2);
    server.write_line("reply").unwrap();
    println!("reply={}", client.read_line().unwrap().unwrap());
    let raw: Vec<u8> = vec![0u8, 1u8, 255u8];
    client.write_bytes(raw.as_slice()).unwrap();
    let got = server.read(3).unwrap();
    println!("bin={} {} {}", got.len(), got[0], got[2]);
    client.write("tail-text").unwrap();
    client.shutdown_write().unwrap();
    let rest = server.read_to_string().unwrap();
    println!("rest={}", rest);
    server.close();
    println!("eof={} closed={}", client.read(16).unwrap().len(), server.is_open() == false);
    let eof_line = client.read_line().unwrap();
    println!("eof_line={}", eof_line.is_none());

    let mut u2 = UdpSocket::bind("127.0.0.1:0").unwrap();
    let u1 = UdpSocket::bind("127.0.0.1:0").unwrap();
    let a1 = u1.local_addr().unwrap();
    let a2 = u2.local_addr().unwrap();
    let d1: Vec<u8> = vec![112u8, 105u8, 110u8, 103u8];
    let sent1 = u1.send_to(d1.as_slice(), a2.as_str()).unwrap();
    let g1 = u2.recv_from(64).unwrap();
    println!("udp1={} {} {} {}", sent1, g1.len(), g1.from == a1, g1.data[1]);
    u1.connect(a2.as_str()).unwrap();
    let d2: Vec<u8> = vec![65u8, 66u8];
    let sent2 = u1.send(d2.as_slice()).unwrap();
    let g2 = u2.recv(64).unwrap();
    println!("udp2={} {}", sent2, g2.len());
    u2.set_timeout_ms(80).unwrap();
    println!("udp_timeout={}", u2.recv_from(16).is_err());

    let resolved = net::resolve("localhost", 8080).unwrap();
    let mut found = false;
    for item in &resolved {
        if item.ends_with(":8080") {
            found = true;
        }
    }
    println!("resolve={} {}", resolved.len() > 0, found);
    println!("bind_err={}", TcpListener::bind("bad-address").is_err());
    println!("connect_err={}", TcpStream::connect("not-an-address").is_err());

    let udp_local = UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    println!("udp_local={}", udp_local.starts_with("127.0.0.1:"));
}
"#,
    )];
    expect_run_leak_check(
        "net_basic",
        files,
        &[
            "listen_ok=true true",
            "addr_match=true true true",
            "lines=hello world",
            "reply=reply",
            "bin=3 0 255",
            "rest=tail-text",
            "eof=0 closed=true",
            "eof_line=true",
            "udp1=4 4 true 105",
            "udp2=2 2",
            "udp_timeout=true",
            "resolve=true true",
            "bind_err=true",
            "connect_err=true",
            "udp_local=true",
        ],
    );
}

#[test]
fn http_client_server_url_and_chunked() {
    let files = &[(
        "root.fe",
        r#"use std::http;
use std::http::{Client, Headers, Method, Request, Response, Server, Url, parse_method, parse_query, percent_encode, percent_decode, status_text};
use std::async::block_on;

async fn serve_three(server: Server) -> Result<String, String> {
    let mut c1 = server.accept()?;
    let req1 = c1.read_request()?;
    let q = req1.query_param("x").unwrap_or("none".to_string());
    let has_headers = format!("{}:{}", req1.headers.contains("X-Client"), req1.headers.contains("X-Default"));
    let text = format!("ok:{}:{}:{}:{}:{}", req1.method.as_str(), req1.path.as_str(), q, req1.body.as_str(), has_headers);
    let resp1 = Response::text(text.as_str());
    c1.write_response(&resp1)?;
    c1.close();

    let mut c2 = server.accept()?;
    let req2 = c2.read_request()?;
    let default_header = req2.headers.get("X-Default").unwrap_or("none".to_string());
    let resp2 = Response::status(404).with_header("X-Test", "yes").with_body("missing");
    c2.write_response(&resp2)?;
    c2.close();

    let mut c3 = server.accept()?;
    let req3 = c3.read_request()?;
    c3.stream().write("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n4\r\nWiki\r\n5\r\npedia\r\n0\r\n\r\n").unwrap();
    c3.close();

    Ok(format!("served:{}:{}:{}", req2.path.as_str(), default_header.as_str(), req3.path.as_str()))
}

fn main() {
    let server = Server::bind("127.0.0.1:0").unwrap();
    let addr = server.local_addr().unwrap();
    let task = serve_three(server);
    let client = Client::new().with_timeout_ms(5000).with_header("X-Default", "d");
    let mut client_headers = Headers::new();
    client_headers.set("X-Client", "c");
    let url1 = format!("http://{}/hello?x=1%202&y=a+b", addr.as_str());
    let resp1 = client.request(Method::Post, url1.as_str(), &client_headers, "payload").unwrap();
    println!("r1={} {} {}", resp1.status, resp1.reason.as_str(), resp1.body.as_str());
    println!("r1_headers={} {}", resp1.headers.get("Content-Type").unwrap(), resp1.is_success());
    let url2 = format!("http://{}/missing", addr.as_str());
    let resp2 = client.get(url2.as_str()).unwrap();
    println!("r2={} {} {} {} {}", resp2.status, resp2.reason.as_str(), resp2.body.as_str(), resp2.headers.get("X-Test").unwrap(), resp2.is_client_error());
    let url3 = format!("http://{}/chunked", addr.as_str());
    let resp3 = client.get(url3.as_str()).unwrap();
    println!("r3={} {} {}", resp3.status, resp3.body.as_str(), resp3.headers.get("Transfer-Encoding").unwrap());
    let served = block_on(task).unwrap();
    println!("served={}", served);

    let u = Url::parse("http://Example.COM:8080/path/to?q=hello%20world&n=2#frag").unwrap();
    println!("url={} {} {} {} {}", u.scheme.as_str(), u.host.as_str(), u.port, u.path.as_str(), u.query.as_str());
    println!("url_parts={} {} {}", u.request_target(), u.host_header(), u.socket_addr());
    let u6 = Url::parse("http://[::1]:80/").unwrap();
    println!("url6={} {}", u6.host_header(), u6.socket_addr());
    println!("url_err={} {} {} {}", Url::parse("https://x/").is_err(), Url::parse("ftp://x/").is_err(), Url::parse("no-scheme").is_err(), Url::parse("http:///path").is_err());
    let qpairs = parse_query("a=1&b=hello+world");
    println!("qp={} {} {}", u.query_param("q").unwrap(), qpairs.len(), qpairs[1].value.as_str());
    println!("enc={} dec={}", percent_encode("a b&c"), percent_decode("a%20b%26c").unwrap());
    println!("method={} {} {}", parse_method("post").unwrap().as_str(), parse_method("nope").is_none(), status_text(418));

    let req = Request::get("/x?y=1").with_header("Accept", "*/*").with_body("abc");
    let req_wire = req.serialize();
    println!("req_wire={} {} {}", req_wire.starts_with("GET /x?y=1 HTTP/1.1\r\n"), req_wire.contains("Content-Length: 3\r\n"), req_wire.ends_with("\r\n\r\nabc"));
    let resp_wire = Response::new(201).with_header("X-A", "1").with_body("hi").serialize();
    println!("resp_wire={} {} {}", resp_wire.starts_with("HTTP/1.1 201 Created\r\n"), resp_wire.contains("Content-Length: 2\r\n"), resp_wire.contains("Connection: close\r\n"));
}
"#,
    )];
    expect_run_leak_check(
        "http_basic",
        files,
        &[
            "r1=200 OK ok:POST:/hello:1 2:payload:true:true",
            "r1_headers=text/plain; charset=utf-8 true",
            "r2=404 Not Found missing yes true",
            "r3=200 Wikipedia chunked",
            "served=served:/missing:d:/chunked",
            "url=http Example.COM 8080 /path/to q=hello%20world&n=2",
            "url_parts=/path/to?q=hello%20world&n=2 Example.COM:8080 Example.COM:8080",
            "url6=[::1] [::1]:80",
            "url_err=true true true true",
            "qp=hello world 2 hello world",
            "enc=a%20b%26c dec=a b&c",
            "method=POST true I'm a teapot",
            "req_wire=true true true",
            "resp_wire=true true true",
        ],
    );
}

#[test]
fn http_client_redirects() {
    expect_run_leak_check(
        "http_redirects",
        &[(
            "root.fe",
            r#"use std::http::{Client, Response, Server};
use std::async::block_on;

async fn serve_chain(server: Server) -> Result<String, String> {
    let base = server.local_addr()?;
    let mut c1 = server.accept()?;
    let r1 = c1.read_request()?;
    let resp1 = Response::status(302).with_header("Location", "/middle");
    c1.write_response(&resp1)?;
    c1.close();
    let mut c2 = server.accept()?;
    let r2 = c2.read_request()?;
    let location = format!("http://{}/final", base.as_str());
    let resp2 = Response::status(301).with_header("Location", location.as_str());
    c2.write_response(&resp2)?;
    c2.close();
    let mut c3 = server.accept()?;
    let r3 = c3.read_request()?;
    let resp3 = Response::text("arrived");
    c3.write_response(&resp3)?;
    c3.close();
    Ok(format!("{}:{}:{}", r1.path.as_str(), r2.path.as_str(), r3.path.as_str()))
}

async fn serve_once(server: Server) -> Result<String, String> {
    let mut c = server.accept()?;
    let req = c.read_request()?;
    let resp = Response::status(302).with_header("Location", "/other");
    c.write_response(&resp)?;
    c.close();
    Ok(req.path.as_str().to_string())
}

async fn serve_loop(server: Server) -> Result<String, String> {
    let mut count: i32 = 0;
    while count < 3 {
        let mut c = server.accept()?;
        let _ = c.read_request()?;
        let resp = Response::status(307).with_header("Location", "/loop");
        c.write_response(&resp)?;
        c.close();
        count += 1;
    }
    Ok(String::from("looped"))
}

fn main() {
    let server = Server::bind("127.0.0.1:0").unwrap();
    let addr = server.local_addr().unwrap();
    let task = serve_chain(server);
    let client = Client::new().with_timeout_ms(5000);
    let url = format!("http://{}/start", addr.as_str());
    let resp = client.get(url.as_str()).unwrap();
    println!("chain={} {} {}", resp.status, resp.reason.as_str(), resp.body.as_str());
    println!("chain_paths={}", block_on(task).unwrap());

    let server2 = Server::bind("127.0.0.1:0").unwrap();
    let addr2 = server2.local_addr().unwrap();
    let task2 = serve_once(server2);
    let no_follow = Client::new().with_timeout_ms(5000).with_follow_redirects(false);
    let url2 = format!("http://{}/start", addr2.as_str());
    let resp2 = no_follow.get(url2.as_str()).unwrap();
    println!("no_follow={} {} {}", resp2.status, resp2.headers.get("Location").unwrap(), block_on(task2).unwrap());

    let server3 = Server::bind("127.0.0.1:0").unwrap();
    let addr3 = server3.local_addr().unwrap();
    let task3 = serve_loop(server3);
    let limited = Client::new().with_timeout_ms(5000).with_max_redirects(2);
    let url3 = format!("http://{}/loop", addr3.as_str());
    let result = limited.get(url3.as_str());
    println!("limit_err={} {}", result.is_err(), block_on(task3).unwrap());
    let message = when result {
        Result::Err(value) => value,
        Result::Ok(_) => String::new(),
    };
    println!("err_has_limit={}", message.contains("too many redirects"));
}
"#,
        )],
        &[
            "chain=200 OK arrived",
            "chain_paths=/start:/middle:/final",
            "no_follow=302 /other /start",
            "limit_err=true looped",
            "err_has_limit=true",
        ],
    );
}

#[test]
fn http_server_keep_alive_requests() {
    expect_run_leak_check(
        "http_keepalive",
        &[(
            "root.fe",
            r#"use std::http::{Method, Request, Response, Server, read_response};
use std::net::TcpStream;
use std::async::block_on;

fn handle_request(req: &Request) -> Response {
    Response::text(req.path.as_str())
}

async fn serve_keepalive(server: Server) -> Result<String, String> {
    let mut connection = server.accept()?;
    connection.serve(handle_request)?;
    connection.close();
    Ok(String::from("served"))
}

fn main() {
    let server = Server::bind("127.0.0.1:0").unwrap();
    let addr = server.local_addr().unwrap();
    let task = serve_keepalive(server);
    let mut stream = TcpStream::connect(addr.as_str()).unwrap();
    stream.write("GET /one HTTP/1.1\r\nHost: localhost\r\nConnection: keep-alive\r\n\r\n").unwrap();
    let r1 = read_response(&mut stream, Method::Get).unwrap();
    stream.write("GET /two HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").unwrap();
    let r2 = read_response(&mut stream, Method::Get).unwrap();
    println!("keepalive={}:{}:{}:{}", r1.body.as_str(), r1.headers.get("Connection").unwrap(), r2.body.as_str(), r2.headers.get("Connection").unwrap());
    stream.close();
    println!("keepalive_server={}", block_on(task).unwrap());
}
"#,
        )],
        &[
            "keepalive=/one:keep-alive:/two:close",
            "keepalive_server=served",
        ],
    );
}

#[test]
fn repr_packed_structs_follow_packed_layout() {
    if !c_compiler_available() {
        eprintln!("skipping `repr_packed_structs_follow_packed_layout`: no C compiler available");
        return;
    }
    let dir = project(
        "repr_packed",
        &[(
            "root.fe",
            r#"@repr(packed)
struct Packed {
    a: u8,
    b: u32,
}

struct Unpacked {
    a: u8,
    b: u32,
}

fn main() {
    let p = Packed { a: 9, b: 7 };
    let u = Unpacked { a: 9, b: 7 };
    println!("{} {}", p.a, u.b);
}
"#,
        )],
    );
    let output = ironc(&dir, &["root.fe", "--emit-c", "-o", "packed_probe"]);
    assert!(
        output.status.success(),
        "packed repr build failed\nstdout:\n{}\nstderr:\n{}",
        stdout(&output),
        stderr(&output)
    );
    let generated = dir
        .join("build")
        .join("debug")
        .join("generated")
        .join("packed_probe__generated.c");
    let c_source = std::fs::read_to_string(&generated).unwrap_or_default();
    let packed_pos = c_source
        .find("#pragma pack(push, 1)\nstruct Iron_Packed")
        .unwrap_or_else(|| panic!("missing packed struct pragma:\n{}", c_source));
    let pack_pop = c_source[packed_pos..]
        .find("#pragma pack(pop)")
        .unwrap_or(0);
    assert!(pack_pop > 0, "missing matching pack pop:\n{}", c_source);
    let unpacked_pos = c_source
        .find("struct Iron_Unpacked {")
        .unwrap_or(0);
    assert!(unpacked_pos > 0, "missing unpacked struct:\n{}", c_source);
    assert!(
        !c_source.contains("#pragma pack(push, 1)\nstruct Iron_Unpacked"),
        "unpacked struct should not use pack pragma:\n{}",
        c_source
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn c_impl_attaches_and_compiles_c_files() {
    expect_run_leak_check(
        "c_impl_basic",
        &[
            (
                "root.fe",
                r#"@impl("helper.c")
@impl("extra.c")
extern "C" {
    fn iron_impl_add(a: i32, b: i32) -> i32;
    fn iron_impl_message() -> String;
    fn iron_impl_triple(x: i32) -> i32;
}

fn main() {
    println!("sum={}", iron_impl_add(20, 22));
    let msg = iron_impl_message();
    println!("msg={}", msg.as_str());
    println!("triple={}", iron_impl_triple(14));
}
"#,
            ),
            (
                "helper.c",
                r#"#include "ironrt.h"

int32_t iron_impl_add(int32_t a, int32_t b) {
    return a + b;
}

IronString iron_impl_message(void) {
    return iron_string_from_cstr("hello from C");
}
"#,
            ),
            (
                "extra.c",
                r#"#include <stdint.h>

int32_t iron_impl_triple(int32_t x) {
    return x * 3;
}
"#,
            ),
        ],
        &["sum=42", "msg=hello from C", "triple=42"],
    );
}

#[test]
fn c_impl_combines_with_link_attribute() {
    let dep_c = if cfg!(windows) {
        r#"#include <windows.h>

int iron_impl_dep(void) {
    return GetCurrentProcessId() != 0 ? 7 : 0;
}
"#
    } else {
        r#"#include <math.h>

int iron_impl_dep(void) {
    return (int)sqrt(9.0);
}
"#
    };
    let link_attr = if cfg!(windows) {
        "@link(\"kernel32\")"
    } else {
        "@link(\"m\")"
    };
    let expected = if cfg!(windows) { "dep=7" } else { "dep=3" };
    let root = format!(
        r#"@impl("dep.c")
{link_attr}
extern "C" {{
    fn iron_impl_dep() -> i32;
}}

fn main() {{
    println!("dep={{}}", iron_impl_dep());
}}
"#
    );
    expect_run_leak_check(
        "c_impl_link",
        &[("root.fe", root.as_str()), ("dep.c", dep_c)],
        &[expected],
    );
}

#[test]
fn c_impl_resolves_relative_to_module_file() {
    expect_run_leak_check(
        "c_impl_module",
        &[
            (
                "root.fe",
                r#"mod inner;

fn main() {
    println!("inner={}", inner::value());
}
"#,
            ),
            (
                "inner/mod.fe",
                r#"@impl("helper.c")
extern "C" {
    fn inner_value() -> i32;
}

pub fn value() -> i32 {
    inner_value()
}
"#,
            ),
            (
                "inner/helper.c",
                r#"#include <stdint.h>

int32_t inner_value(void) {
    return 99;
}
"#,
            ),
            (
                "helper.c",
                r#"#include <stdint.h>

int32_t inner_value(void) {
    return 11;
}
"#,
            ),
        ],
        &["inner=99"],
    );
}

#[test]
fn c_impl_falls_back_to_root_file_directory() {
    expect_run_leak_check(
        "c_impl_root_fallback",
        &[
            (
                "root.fe",
                r#"mod inner;

fn main() {
    println!("fallback={}", inner::value());
}
"#,
            ),
            (
                "inner/mod.fe",
                r#"@impl("root_helper.c")
extern "C" {
    fn root_helper_value() -> i32;
}

pub fn value() -> i32 {
    root_helper_value()
}
"#,
            ),
            (
                "root_helper.c",
                r#"#include <stdint.h>

int32_t root_helper_value(void) {
    return 77;
}
"#,
            ),
        ],
        &["fallback=77"],
    );
}

#[test]
fn c_impl_rebuilds_when_c_file_changes() {
    if !c_compiler_available() {
        eprintln!("skipping `c_impl_rebuilds_when_c_file_changes`: no C compiler available");
        return;
    }
    let dir = project(
        "c_impl_rebuild",
        &[
            (
                "root.fe",
                r#"@impl("helper.c")
extern "C" {
    fn c_impl_value() -> i32;
}

fn main() {
    println!("value={}", c_impl_value());
}
"#,
            ),
            (
                "helper.c",
                r#"#include <stdint.h>

int32_t c_impl_value(void) {
    return 1;
}
"#,
            ),
        ],
    );
    let first = ironc(&dir, &["root.fe", "--run"]);
    assert!(
        first.status.success() && stdout(&first).contains("value=1"),
        "first build failed\nstdout:\n{}\nstderr:\n{}",
        stdout(&first),
        stderr(&first)
    );
    std::fs::write(
        dir.join("helper.c"),
        "#include <stdint.h>\n\nint32_t c_impl_value(void) {\n    return 2;\n}\n",
    )
    .unwrap();
    let second = ironc(&dir, &["root.fe", "--run"]);
    assert!(
        second.status.success() && stdout(&second).contains("value=2"),
        "rebuild after C change failed\nstdout:\n{}\nstderr:\n{}",
        stdout(&second),
        stderr(&second)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn c_impl_attribute_errors() {
    expect_error(
        "c_impl_on_fn",
        &[(
            "root.fe",
            "@impl(\"helper.c\")\nfn helper() {}\nfn main() {}\n",
        )],
        "`@impl` can only be applied to an `extern` block",
    );
    expect_error(
        "c_impl_missing",
        &[(
            "root.fe",
            "@impl(\"missing.c\")\nextern \"C\" {\n    fn missing_fn();\n}\nfn main() {}\n",
        )],
        "`@impl` C file `missing.c` was not found",
    );
    expect_error(
        "c_impl_args",
        &[(
            "root.fe",
            "@impl(\"a.c\", \"b.c\")\nextern \"C\" {\n    fn some_fn();\n}\nfn main() {}\n",
        )],
        "`@impl` expects exactly one string path argument",
    );
}

#[test]
fn c_impl_builds_static_and_shared_libraries() {
    if !c_compiler_available() {
        eprintln!("skipping `c_impl_builds_static_and_shared_libraries`: no C compiler available");
        return;
    }
    let dir = project(
        "c_impl_lib",
        &[
            (
                "lib.fe",
                r#"@impl("impl.c")
extern "C" {
    fn impl_helper(x: i32) -> i32;
}

extern "C" fn exposed(x: c_int) -> c_int {
    impl_helper(x)
}
"#,
            ),
            (
                "impl.c",
                r#"int impl_helper(int x) {
    return x + 5;
}
"#,
            ),
        ],
    );
    for kind in ["static", "shared"] {
        let output = ironc(&dir, &["lib.fe", "--library", kind]);
        assert!(
            output.status.success(),
            "c_impl library `{}` failed\nstdout:\n{}\nstderr:\n{}",
            kind,
            stdout(&output),
            stderr(&output)
        );
        let path = match kind {
            "static" => {
                if cfg!(windows) {
                    dir.join("lib.lib")
                } else {
                    dir.join("liblib.a")
                }
            }
            _ => {
                if cfg!(windows) {
                    dir.join("lib.dll")
                } else if cfg!(target_os = "macos") {
                    dir.join("liblib.dylib")
                } else {
                    dir.join("liblib.so")
                }
            }
        };
        assert!(path.is_file(), "missing {}", path.display());
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn analyzer_symbols_and_mod_use_completion() {
    let dir = project(
        "analyzer_symbols_mod_use",
        &[
            (
                "root.fe",
                r#"mod models;
use models::user::{User, make_user};

fn main() {
    let u = make_user();
    let _ = User { name: u.name };
}
"#,
            ),
            ("models/mod.fe", "pub mod user;\n"),
            (
                "models/user.fe",
                r#"pub struct User {
    pub name: String,
}

pub fn make_user() -> User {
    User { name: "iron".to_string() }
}
"#,
            ),
            ("extra.fe", "pub fn extra() -> i32 { 1 }\n"),
            ("pkg/mod.fe", "pub fn pkg() -> i32 { 2 }\n"),
        ],
    );
    let root = dir.join("root.fe");
    let models = dir.join("models").join("mod.fe");
    let user = dir.join("models").join("user.fe");
    let server = env!("CARGO_BIN_EXE_ironc");
    let jstr = |s: &str| {
        s.replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n")
            .replace('\r', "\\r")
    };
    let root_json = jstr(&root.display().to_string());
    let text = std::fs::read_to_string(&root).unwrap();
    let body_json = jstr(&text);
    let def = |id: u32, line: u32, column: u32| -> String {
        format!(
            "{{\"id\":{},\"method\":\"definition\",\"root\":\"{}\",\"file\":\"{}\",\"text\":\"{}\",\"line\":{},\"column\":{},\"overrides\":{{}}}}\n",
            id, root_json, root_json, body_json, line, column
        )
    };
    let complete = |id: u32, text: &str, line: u32, column: u32| -> String {
        format!(
            "{{\"id\":{},\"method\":\"complete\",\"root\":\"{}\",\"file\":\"{}\",\"text\":\"{}\",\"line\":{},\"column\":{},\"overrides\":{{}}}}\n",
            id, root_json, root_json, jstr(text), line, column
        )
    };
    let symbols_req = format!(
        "{{\"id\":6,\"method\":\"documentSymbols\",\"root\":\"{}\",\"file\":\"{}\",\"text\":\"{}\",\"overrides\":{{}}}}\n",
        root_json,
        jstr(&user.display().to_string()),
        jstr(&std::fs::read_to_string(&user).unwrap())
    );
    let workspace_req = format!(
        "{{\"id\":7,\"method\":\"workspaceSymbols\",\"root\":\"{}\",\"file\":\"{}\",\"text\":\"\",\"overrides\":{{}},\"query\":\"make\"}}\n",
        root_json, root_json
    );
    let use_root_text = format!("{}\nuse \n", text);
    let use_root_line = use_root_text
        .lines()
        .position(|l| l == "use ")
        .unwrap() as u32
        + 1;
    let use_models_text = format!("{}\nuse models::\n", text);
    let use_models_line = use_models_text
        .lines()
        .position(|l| l == "use models::")
        .unwrap() as u32
        + 1;
    let use_item_text = format!("{}\nuse models::user::m\n", text);
    let use_item_line = use_item_text
        .lines()
        .position(|l| l.contains("use models::user::m"))
        .unwrap() as u32
        + 1;
    let mod_text = "mod \nfn main() {}\n";
    let requests = [
        def(1, 1, 5),   // mod models -> models/mod.fe
        def(2, 2, 5),   // models in use -> models/mod.fe
        def(3, 2, 14),  // user in use -> models/user.fe
        def(4, 2, 20),  // User in use -> models/user.fe struct
        def(5, 5, 14),  // make_user call -> models/user.fe fn
        symbols_req,
        workspace_req,
        complete(8, &use_root_text, use_root_line, 5),
        complete(9, &use_models_text, use_models_line, 13),
        complete(10, &use_item_text, use_item_line, 20),
        complete(11, mod_text, 1, 5),
    ];
    let refs: Vec<&str> = requests.iter().map(|s| s.as_str()).collect();
    let output = run_analyzer(server, &refs);
    let lines: Vec<&str> = output.lines().collect();
    assert_eq!(lines.len(), requests.len(), "output:\n{}", output);
    let expect_loc = |idx: usize, file_needle: &str, line: u32, col: u32| {
        assert!(
            lines[idx].contains("\"location\":{")
                && lines[idx].contains(file_needle)
                && lines[idx].contains(&format!("\"line\":{},\"column\":{}", line, col)),
            "request {}: expected {}:{}:{}, got {}",
            idx + 1,
            file_needle,
            line,
            col,
            lines[idx]
        );
    };
    let _ = models;
    expect_loc(0, "mod.fe", 1, 1);
    expect_loc(1, "mod.fe", 1, 1);
    expect_loc(2, "user.fe", 1, 1);
    expect_loc(3, "user.fe", 1, 12);
    expect_loc(4, "user.fe", 5, 8);
    assert!(
        lines[5].contains("\"name\":\"User\"") && lines[5].contains("\"name\":\"name\""),
        "missing struct/field symbols: {}",
        lines[5]
    );
    assert!(
        lines[5].contains("\"name\":\"make_user\""),
        "missing function symbol: {}",
        lines[5]
    );
    assert!(
        lines[6].contains("\"name\":\"make_user\"") && lines[6].contains("user.fe"),
        "missing workspace symbol: {}",
        lines[6]
    );
    assert!(
        lines[7].contains("\"label\":\"models\"") && lines[7].contains("\"label\":\"std\""),
        "missing use root module completions: {}",
        lines[7]
    );
    assert!(
        lines[8].contains("\"label\":\"user\""),
        "missing nested module completion: {}",
        lines[8]
    );
    assert!(
        lines[9].contains("\"label\":\"make_user\""),
        "missing module item completion: {}",
        lines[9]
    );
    assert!(
        lines[10].contains("\"label\":\"extra\"") && lines[10].contains("\"label\":\"pkg\""),
        "missing mod declaration completions: {}",
        lines[10]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn build_directory_lives_in_working_directory_and_records_args() {
    if !c_compiler_available() {
        eprintln!("skipping `build_directory_lives_in_working_directory_and_records_args`: no C compiler available");
        return;
    }
    let dir = project(
        "cwd_build_dir",
        &[
            (
                "app/root.fe",
                "mod helper;\nfn main() { println!(\"value={}\", helper::value()); }\n",
            ),
            (
                "app/helper.fe",
                "pub fn value() -> i32 { 42 }\n",
            ),
        ],
    );
    let output = ironc(&dir, &["app/root.fe", "--run"]);
    assert!(
        output.status.success(),
        "build failed\nstdout:\n{}\nstderr:\n{}",
        stdout(&output),
        stderr(&output)
    );
    assert!(
        stdout(&output).contains("value=42"),
        "unexpected output:\n{}",
        stdout(&output)
    );
    assert!(
        dir.join("build").join("debug").join(".iron-cache").join("manifest.txt").is_file(),
        "expected build directory in compiler working directory"
    );
    assert!(
        !dir.join("app").join("build").exists(),
        "build directory should not be created next to the root file"
    );
    let info_path = dir.join("build").join("last-build.json");
    let info = std::fs::read_to_string(&info_path).unwrap_or_default();
    assert!(
        info.contains("\"root\"") && info.contains("root.fe"),
        "missing root in build metadata: {}",
        info
    );
    assert!(
        dir.join("build")
            .join("debug")
            .join(".iron-cache")
            .join("build.json")
            .is_file(),
        "missing per-mode build metadata"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

fn ferrite_binary() -> &'static Path {
    static FERRITE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    FERRITE.get_or_init(|| {
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("compiler crate should live inside the repository")
            .to_path_buf();
        let root_fe = repo_root.join("ferrite").join("src").join("root.fe");
        let tool_dir = std::env::temp_dir().join(format!(
            "iron_e2e_ferrite_tool_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tool_dir);
        std::fs::create_dir_all(&tool_dir).unwrap();
        let exe_name = if cfg!(windows) { "ferrite.exe" } else { "ferrite" };
        let exe = tool_dir.join(exe_name);
        let output = Command::new(bin())
            .arg(root_fe.to_str().unwrap())
            .arg("-o")
            .arg(exe.to_str().unwrap())
            .current_dir(&repo_root)
            .output()
            .expect("failed to run ironc to build ferrite");
        assert!(
            output.status.success(),
            "building ferrite failed\nstdout:\n{}\nstderr:\n{}",
            stdout(&output),
            stderr(&output)
        );
        exe
    })
}

#[test]
fn ferrite_init_build_run_and_test() {
    if !c_compiler_available() {
        eprintln!("skipping `ferrite_init_build_run_and_test`: no C compiler available");
        return;
    }
    let ferrite = ferrite_binary();
    let dir = project("ferrite_cli", &[]);
    let app_dir = dir.join("hello app");
    let init = Command::new(ferrite)
        .arg("init")
        .arg(app_dir.to_str().unwrap())
        .output()
        .expect("failed to run ferrite init");
    assert!(
        init.status.success(),
        "init failed\nstdout:\n{}\nstderr:\n{}",
        stdout(&init),
        stderr(&init)
    );
    assert!(app_dir.join("ferrite.json").is_file());
    assert!(app_dir.join("src").join("root.fe").is_file());

    let run = Command::new(ferrite)
        .arg("run")
        .current_dir(&app_dir)
        .env("IRONC", bin())
        .output()
        .expect("failed to run ferrite run");
    assert!(
        run.status.success(),
        "run failed\nstdout:\n{}\nstderr:\n{}",
        stdout(&run),
        stderr(&run)
    );
    assert!(
        stdout(&run).contains("Hello, world!"),
        "run output did not include hello world:\n{}",
        stdout(&run)
    );
    let exe_name = if cfg!(windows) { "hello app.exe" } else { "hello app" };
    assert!(app_dir.join("target").join("debug").join(exe_name).is_file());

    std::fs::write(
        app_dir.join("src").join("root.fe"),
        "fn main() {}\n\n@test\nfn addition() { assert_eq!(2 + 2, 4); }\n",
    )
    .unwrap();
    let test = Command::new(ferrite)
        .arg("test")
        .current_dir(&app_dir)
        .env("IRONC", bin())
        .output()
        .expect("failed to run ferrite test");
    assert!(
        test.status.success(),
        "test failed\nstdout:\n{}\nstderr:\n{}",
        stdout(&test),
        stderr(&test)
    );
    assert!(
        stdout(&test).contains("PASS") && stdout(&test).contains("1 passed"),
        "unexpected test output:\n{}",
        stdout(&test)
    );

    let publish = Command::new(ferrite)
        .arg("publish")
        .current_dir(&app_dir)
        .output()
        .expect("failed to run ferrite publish");
    assert!(!publish.status.success());
    assert!(
        stderr(&publish).contains("not implemented"),
        "unexpected publish error:\n{}",
        stderr(&publish)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ferrite_single_target_packages_and_release() {
    if !c_compiler_available() {
        eprintln!("skipping `ferrite_single_target_packages_and_release`: no C compiler available");
        return;
    }
    let ferrite = ferrite_binary();
    let dir = project(
        "ferrite_single",
        &[
            (
                "ferrite.json",
                r#"{
  "name": "single",
  "version": "0.2.0",
  "kind": "bin",
  "root": "src/root.fe",
  "dependencies": { "somepkg": "1.2.3" }
}"#,
            ),
            ("src/root.fe", "fn main() { println!(\"single target\"); }\n"),
        ],
    );
    let run = Command::new(ferrite)
        .arg("run")
        .current_dir(&dir)
        .env("IRONC", bin())
        .output()
        .expect("failed to run ferrite run");
    assert!(
        run.status.success(),
        "single target run failed\nstdout:\n{}\nstderr:\n{}",
        stdout(&run),
        stderr(&run)
    );
    assert!(
        stdout(&run).contains("single target"),
        "unexpected run output:\n{}",
        stdout(&run)
    );
    assert!(
        stderr(&run).contains("somepkg 1.2.3"),
        "expected package dependency warning, got:\n{}",
        stderr(&run)
    );
    let exe_name = if cfg!(windows) { "single.exe" } else { "single" };
    assert!(dir.join("target").join("debug").join(exe_name).is_file());

    let release = Command::new(ferrite)
        .args(["build", "--release"])
        .current_dir(&dir)
        .env("IRONC", bin())
        .output()
        .expect("failed to run ferrite release build");
    assert!(
        release.status.success(),
        "release build failed\nstdout:\n{}\nstderr:\n{}",
        stdout(&release),
        stderr(&release)
    );
    let release_exe = dir.join("target").join("release").join(exe_name);
    assert!(release_exe.is_file());
    let direct_run = Command::new(&release_exe)
        .output()
        .expect("failed to run release binary");
    assert!(
        direct_run.status.success() && stdout(&direct_run).contains("single target"),
        "release binary failed\nstdout:\n{}\nstderr:\n{}",
        stdout(&direct_run),
        stderr(&direct_run)
    );

    let legacy_dir = project(
        "ferrite_legacy",
        &[
            (
                "ferrite.json",
                r#"{
  "name": "legacy",
  "version": "0.1.0",
  "primary": "main",
  "targets": { "main": { "root": "src/root.fe" } }
}"#,
            ),
            ("src/root.fe", "fn main() {}\n"),
        ],
    );
    let legacy = Command::new(ferrite)
        .arg("build")
        .current_dir(&legacy_dir)
        .env("IRONC", bin())
        .output()
        .expect("failed to run ferrite legacy build");
    assert!(!legacy.status.success());
    assert!(
        stderr(&legacy).contains("not supported"),
        "expected multi-target rejection, got:\n{}",
        stderr(&legacy)
    );

    let bad_dep_dir = project(
        "ferrite_bad_dep",
        &[
            (
                "ferrite.json",
                r#"{
  "name": "bad",
  "version": "0.1.0",
  "root": "src/root.fe",
  "dependencies": ["broken"]
}"#,
            ),
            ("src/root.fe", "fn main() {}\n"),
        ],
    );
    let bad_dep = Command::new(ferrite)
        .arg("build")
        .current_dir(&bad_dep_dir)
        .env("IRONC", bin())
        .output()
        .expect("failed to run ferrite bad dependency build");
    assert!(!bad_dep.status.success());
    assert!(
        stderr(&bad_dep).contains("must include a version"),
        "expected package version error, got:\n{}",
        stderr(&bad_dep)
    );

    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&legacy_dir);
    let _ = std::fs::remove_dir_all(&bad_dep_dir);
}
