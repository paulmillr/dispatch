use super::*;

fn named(command: &str, description: Option<&str>) -> (String, String) {
    let tool = described(command, Path::new("/work"), description);
    assert_eq!((tool.input.as_str(), tool.shell.as_ref().map(|shell| shell.command.as_str())), (command, Some(command)));
    (tool.title, tool.summary)
}
fn pair(title: &str, summary: &str) -> (String, String) { (title.into(), summary.into()) }

#[test]
fn a_command_is_named_by_what_the_agent_says_it_is_for() {
    let script = "python3 -B - <<'EOF'\nimport json\nprint(1)\nEOF";
    assert_eq!(named(script, Some("Invoice totals check")), pair("Shell", "Invoice totals check"));
    assert_eq!(named("npm run lint -- --fix", Some("  Fix lint errors\nand more")), pair("Shell", "Fix lint errors"));
    assert_eq!(named("rg total src | head", Some("Find where totals are summed")), pair("Search", "Find where totals are summed"));
    assert_eq!(named("cat a.txt\nmake", Some("Read the notes and build")), pair("Run commands", "Read the notes and build"));
    // Nothing said: the command, as before.
    for description in [None, Some(""), Some(" \n ")] {
        assert_eq!(named("npm run lint", description), pair("Shell", "npm run lint"));
    }
}

#[test]
fn a_command_whose_label_says_it_exactly_keeps_it() {
    let said = Some("Look at the file");
    assert_eq!(named("sed -n 1,40p notes.txt", said), pair("Read", "notes.txt · lines 1–40"));
    assert_eq!(named("rg total src", said), pair("Search", "total · in src"));
    assert_eq!(named("cargo test", said), pair("Run tests", "Rust"));
    assert_eq!(named("git status --short", said).0, "Check working-tree changes");
}

#[test]
fn a_script_nobody_named_is_named_by_itself() {
    let name = |command: &str| named(command, None).1;
    assert_eq!(name("python3 -B - <<'EOF'\nimport json\nprint(1)\nEOF"), "Python script · 2 lines");
    assert_eq!(name("cd /work && python3 - <<EOF | tail -1\n\n# Sum the invoices\nprint(1)\nEOF\necho done"), "Sum the invoices");
    assert_eq!(name("node <<\"JS\"\n// Check the totals\nJS"), "Check the totals");
    assert_eq!(name("/usr/bin/python3.12 <<-EOF\nprint(1)\nEOF"), "Python script · 1 line");
    assert_eq!(name("bash <<EOF\nls\npwd"), "Shell script · 2 lines", "a script without its end");
    // Not a script: the first line stays.
    assert_eq!(name("python3 -c 'print(1 << 2)'"), "python3 -c 'print(1 << 2)'");
    assert_eq!(name("python3 <<<'print(1)'"), "python3 <<<'print(1)'");
    assert_eq!(named("cat > notes.txt <<'EOF'\nhello\nEOF", None), pair("Shell", "cat > notes.txt <<'EOF'"));
}
