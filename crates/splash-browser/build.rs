fn main() {
    // cef-dll-sys copies libcef.so next to the binary; find it there at runtime.
    println!("cargo:rustc-link-arg-bins=-Wl,-rpath,$ORIGIN");
}
