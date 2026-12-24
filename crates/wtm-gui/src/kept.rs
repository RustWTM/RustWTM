//! Choices kept in egui's memory (theme, accent, table sorts, pins, notes)
//! across versions.
//!
//! egui files a persisted value under its id combined with its Rust type id,
//! and the compiler gives the same type another id in another build. After an
//! update the saved value is still in the file, but out of reach. It is found
//! again here by its id alone.
use std::collections::HashMap;
use std::sync::Arc;

use eframe::egui::{Context, Id, util::id_type_map::SerializableAny};

/// Where eframe stores egui's memory.
pub const STORAGE_KEY: &str = "egui";

/// Saved values as RON, by the value of their id.
#[derive(Clone)]
struct Saved(Arc<HashMap<u64, String>>);

#[derive(serde::Deserialize)]
struct Memory {
    data: Entries,
}

#[derive(serde::Deserialize)]
struct Entries(Vec<(u64, Entry)>);

#[derive(serde::Deserialize)]
struct Entry {
    type_id: TypeId,
    ron: String,
    generation: usize,
}

#[derive(serde::Deserialize)]
struct TypeId(u64);

fn saved_id() -> Id {
    Id::unique("kept-from-earlier-versions")
}

/// Makes the values in `memory`, the saved text of egui's memory, available
/// to [`load`]. Of several versions' values, the one used last is taken.
pub fn restore(ctx: &Context, memory: &str) {
    let Ok(Memory {
        data: Entries(list),
    }) = ron::from_str(memory)
    else {
        return;
    };
    let mut newest: HashMap<u64, Entry> = HashMap::new();
    for (key, entry) in list {
        // egui's key is the id and the type id, combined with XOR.
        let id = key ^ entry.type_id.0;
        // The generation counts the runs since a value was last used.
        if newest
            .get(&id)
            .is_none_or(|kept| entry.generation < kept.generation)
        {
            newest.insert(id, entry);
        }
    }
    let values = newest.into_iter().map(|(id, e)| (id, e.ron)).collect();
    ctx.data_mut(|d| d.insert_temp(saved_id(), Saved(Arc::new(values))));
}

/// The value kept under `id`, by this version or an earlier one.
pub fn load<T: SerializableAny>(ctx: &Context, id: Id) -> Option<T> {
    ctx.data_mut(|d| {
        if let Some(value) = d.get_persisted(id) {
            return Some(value);
        }
        let saved = d.get_temp::<Saved>(saved_id())?;
        let value: T = ron::from_str(saved.0.get(&id.value())?).ok()?;
        d.insert_persisted(id, value.clone());
        Some(value)
    })
}

pub fn store<T: SerializableAny>(ctx: &Context, id: Id, value: T) {
    ctx.data_mut(|d| d.insert_persisted(id, value));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::AppTheme;

    /// The theme as other builds saved it: same text, another type id.
    #[derive(Clone, serde::Serialize, serde::Deserialize)]
    enum Older {
        Light,
    }
    #[derive(Clone, serde::Serialize, serde::Deserialize)]
    enum Earlier {
        Frappe,
    }

    fn id() -> Id {
        Id::unique("app-theme")
    }

    /// Closes the window and opens the next one, as eframe does.
    fn restart(ctx: &Context) -> Context {
        let text = ctx.memory(|m| ron::to_string(m).unwrap());
        let next = Context::default();
        next.memory_mut(|m| *m = ron::from_str(&text).unwrap());
        restore(&next, &text);
        next
    }

    #[test]
    fn a_choice_saved_by_another_build_is_found_again() {
        let ctx = Context::default();
        store(&ctx, id(), Earlier::Frappe);
        let ctx = restart(&ctx);
        // What egui alone does after an update.
        assert!(
            ctx.data_mut(|d| d.get_persisted::<AppTheme>(id()))
                .is_none()
        );
        assert_eq!(AppTheme::load(&ctx), AppTheme::Frappe);
        let ctx = restart(&ctx);
        assert_eq!(
            ctx.data_mut(|d| d.get_persisted::<AppTheme>(id())),
            Some(AppTheme::Frappe),
            "saved again as this build's own"
        );
    }

    #[test]
    fn the_choice_used_last_wins_and_this_builds_own_comes_first() {
        let ctx = Context::default();
        store(&ctx, id(), Older::Light);
        let ctx = restart(&ctx);
        store(&ctx, id(), Earlier::Frappe);
        let ctx = restart(&ctx);
        assert_eq!(AppTheme::load(&ctx), AppTheme::Frappe);
        store(&ctx, id(), AppTheme::Oled);
        let ctx = restart(&ctx);
        assert_eq!(AppTheme::load(&ctx), AppTheme::Oled);
    }

    #[test]
    fn unreadable_memory_or_values_leave_the_defaults() {
        let ctx = Context::default();
        restore(&ctx, "not saved by egui");
        assert_eq!(load::<AppTheme>(&ctx, id()), None);
        store(&ctx, id(), "Sepia".to_owned());
        let ctx = restart(&ctx);
        assert_eq!(load::<AppTheme>(&ctx, id()), None);
    }
}
