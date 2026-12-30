//! wisp's examples in a page. The module is loaded once; the page calls the
//! start function of the program it wants.

macro_rules! programs {
    ($($name:ident $start:ident $path:literal;)*) => {$(
        #[path = $path]
        #[allow(dead_code, unused_must_use)]
        mod $name;
        #[unsafe(no_mangle)]
        pub extern "C" fn $start() {
            let _ = $name::main();
        }
    )*};
}

programs! {
    counter start_counter "../../../examples/counter.rs";
    roaster start_roaster "../../../examples/roaster.rs";
    gallery start_gallery "../../../examples/gallery.rs";
    todo start_todo "../../../examples/todo.rs";
}
