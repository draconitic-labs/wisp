# The same to-do list, six ways

One small window: a heading, a text field with an Add button, a scrolling list
of checkboxes, and a count of what is left. Written once with each of wisp,
egui, iced, Slint, Tauri and Electron, in the way each one's documentation
shows.

`measure.sh APP` builds one from nothing and prints how many crates it
compiles, how long that takes, how big the program is, and its memory (the
proportional set size of all its processes, fifteen seconds after it starts).
The workflow `compare.yml` does this for each on a fresh GitHub runner under
Xvfb, and keeps the crate lists and a screenshot of each window.

What to know when reading the numbers:

- All five Rust programs use the same release profile (LTO, one codegen unit,
  `panic = "abort"`, stripped).
- A runner has no graphics card, so toolkits that draw with the GPU load a
  software one there. That adds memory they would not use on a real machine.
- Tauri also needs the system's WebKitGTK, which is not in its size. Electron's
  size is its unpacked runtime.
- The others do more than wisp in places: drawing on the GPU, native mobile
  apps, a web engine.
