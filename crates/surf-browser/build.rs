fn main() {
    // cef-dll-sys copies libcef.so next to the binary; find it there at
    // runtime. An RPATH (not RUNPATH): it also finds the libraries of the
    // libraries there, which the AppImage bundles next to it.
    println!("cargo:rustc-link-arg-bins=-Wl,-rpath,$ORIGIN");
    println!("cargo:rustc-link-arg-bins=-Wl,--disable-new-dtags");
}
