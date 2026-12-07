/// A diagnostic to a stderr that is gone is dropped, not a panic: a remote helper ending after its SSH session aborted
/// in eprintln! (tmux Source::end, Reactor::close) and left its capture without its end.
#[test]
fn a_note_to_a_stderr_that_is_gone_is_dropped() {
    struct Gone;
    impl std::io::Write for Gone {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> { Err(std::io::ErrorKind::BrokenPipe.into()) }
        fn flush(&mut self) -> std::io::Result<()> { Err(std::io::ErrorKind::BrokenPipe.into()) }
    }
    super::note(&mut Gone, format_args!("dispatch-helper: {}", "gone"));
}
