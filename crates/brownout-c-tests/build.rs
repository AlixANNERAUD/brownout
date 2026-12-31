//! Compiles the C counter in its correct form and in its faulty form.

fn main() {
    println!("cargo::rerun-if-changed=c");
    println!("cargo::rerun-if-changed=../brownout/include/brownout.h");
    let counter = || {
        let mut build = cc::Build::new();
        build
            .file("c/counter.c")
            .include("c")
            .include("../brownout/include")
            .std("c99")
            .warnings_into_errors(true);
        build
    };
    counter().compile("counter");
    counter()
        .define("COUNTER_WITHOUT_CHECK", None)
        .define("counter_get", "faulty_counter_get")
        .define("counter_set", "faulty_counter_set")
        .compile("faulty_counter");
}
