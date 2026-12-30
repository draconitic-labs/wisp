#![windows_subsystem = "windows"]
use slint::{Model, VecModel};
use std::rc::Rc;

slint::slint! {
    import { Button, CheckBox, LineEdit, ListView, HorizontalBox, VerticalBox } from "std-widgets.slint";
    export struct Item { text: string, done: bool }
    export component Todo inherits Window {
        title: "To do";
        preferred-width: 420px;
        preferred-height: 520px;
        in property <[Item]> items;
        in property <int> left;
        callback add(string);
        callback done(int, bool);
        VerticalBox {
            Text { text: "To do"; font-size: 24px; font-weight: 700; }
            HorizontalBox {
                padding: 0;
                draft := LineEdit { placeholder-text: "What next?"; accepted => { root.add(draft.text); draft.text = ""; } }
                Button { text: "Add"; clicked => { root.add(draft.text); draft.text = ""; } }
            }
            ListView {
                for item[i] in items: CheckBox { text: item.text; checked: item.done; toggled => { root.done(i, self.checked); } }
            }
            Text { text: left + " left"; }
        }
    }
}

fn main() -> Result<(), slint::PlatformError> {
    let ui = Todo::new()?;
    let items = Rc::new(VecModel::<Item>::default());
    ui.set_items(items.clone().into());
    let left = { let (ui, items) = (ui.as_weak(), items.clone()); move || ui.unwrap().set_left(items.iter().filter(|i| !i.done).count() as i32) };
    ui.on_add({ let (items, left) = (items.clone(), left.clone()); move |t| if !t.is_empty() { items.push(Item { text: t, done: false }); left(); } });
    ui.on_done(move |i, done| { let mut it = items.row_data(i as usize).unwrap(); it.done = done; items.set_row_data(i as usize, it); left(); });
    ui.run()
}
