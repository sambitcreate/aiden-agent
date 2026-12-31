//! The v0.1 component catalog (design.md 2.10, 3.5). One module per row; builders end in
//! `.build(&Pal, &Type) -> El`. Handlers are generic over the app state `S`; state that React keeps
//! in hooks (open menus, highlighted items, tooltip clocks) is a plain value the app owns.

pub mod banner_stack;
pub mod bot_cards;
pub mod button;
pub mod command;
pub mod controls;
pub mod data;
pub mod date_time;
pub mod field;
pub mod file_actions;
pub mod floating_player;
pub mod marks;
pub mod notice_card;
pub mod overlay;
pub mod save_banner;
pub mod settings;
pub mod settings_subpage;
pub mod shell;
pub mod skeleton;
pub mod text;
pub mod theme_tile;
pub mod toast_view;
pub mod usage_data_sheet;

/// A boxed press handler.
pub type Handler<S> = Box<dyn Fn(&mut S, &mut rune::Tx)>;

/// A shared handler that picks an item by id (`onSelect`).
pub type SelectHandler<S> = std::rc::Rc<dyn Fn(&mut S, &str, &mut rune::Tx)>;

/// A shared handler told which item the pointer is over.
pub type IndexHandler<S> = std::rc::Rc<dyn Fn(&mut S, usize)>;

/// A shared handler told which row the pointer is over (`None` when it leaves).
pub type RowHandler<S> = std::rc::Rc<dyn Fn(&mut S, Option<usize>)>;

/// A shared handler that runs a toast's action (`id`, action id).
pub type ToastActionHandler<S> = std::rc::Rc<dyn Fn(&mut S, crate::toast::ToastId, &str, &mut rune::Tx)>;

/// Dims a disabled control (`disabled:opacity-45`).
pub const DISABLED_OPACITY: f32 = 0.45;
