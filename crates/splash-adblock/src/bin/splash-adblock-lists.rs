//! Prints the filter lists the browser keeps up to date, one
//! `<file name> <address>` per line (the package workflow downloads the
//! copy it ships with this).

fn main() {
    for (name, url) in splash_adblock::update::LISTS {
        println!("{name} {url}");
    }
}
