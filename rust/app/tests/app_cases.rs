// Automatically skipped cases: []
#[test]
fn recorded_cases() {
    trycmd::TestCases::new()
        .register_bin("bridge", std::path::Path::new(env!("CARGO_BIN_EXE_bridge")))
        .case("../app-cases/*.toml");
}
