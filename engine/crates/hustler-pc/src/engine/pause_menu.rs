//! Two rows of ours in the game's pause menu: "Vodka-Arc130V Settings" opens the player's settings ([`crate::panels`]), "Quit Game" ends the game after the
//! game's own question whether that is meant.
//!
//! As the pause page comes up, its "Settings" row is cloned twice by the engine's own functions, so that pad, keyboard, mouse, focus and sounds are the
//! engine's. A clone gets an id, a text and an event of its own; the event is caught where the engine would act on it. How the engine's menus are made
//! and where all of this is was found by PengVIn (Panzanella and contributors, GPL-3.0-or-later, `apps/pengvin/src/pengvin_menu/{menu,hook,page,icon}.rs`,
//! ea4357c8).
use std::ffi::CStr;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::*};

use larp_game::hooks::Function;
use windows::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows::Win32::System::Threading::GetCurrentProcess;

/// Where the engine has what this needs.
mod at {
    pub const PAGE_VTABLE: usize = 0x61a_1ac0;
    pub const GRID_VTABLE: usize = 0x631_ad00;
    pub const ROW_VTABLE: usize = 0x631_0470;
    pub const TEXT_VTABLE: usize = 0x61a_2c90;
    pub const BEHAVIOR_VTABLE: usize = 0x61b_ed90;
    pub const IMAGE_VTABLE: usize = 0x619_dba0;
    pub const SHAPE_VTABLE: usize = 0x663_ef50;

    /// Entries of those tables, in bytes, and the functions that stand there.
    pub const PAGE_ATTACHED: (usize, usize) = (PAGE_VTABLE + 0xd0, 0x594_9b30);
    pub const GRID_ENDS: (usize, usize) = (GRID_VTABLE, 0x22c_c910);
    pub const IMAGE_DRAWN: (usize, usize) = (IMAGE_VTABLE + 0xf8, 0x22c_aa20);

    /// What an image does before its picture; whether what shows it is there; its size in pixels.
    pub const NODE_DRAWN: usize = 0x059_1980;
    pub const IS_SHOWN: usize = 0x530_d6f0;
    pub const SIZE: usize = 0x059_3e30;
    /// A shape in place of a picture: its memory, its fills, its path in twentieths of a pixel, and who shows it (and then owns it).
    pub const SHAPE_HEAP: usize = 0xabc_c310;
    pub const FILLS: usize = 0x025_ea80;
    pub const START_PATH: usize = 0x059_a140;
    pub const MOVE_TO: usize = 0x059_adf0;
    pub const LINE_TO: usize = 0x059_8eb0;
    pub const SET_SHAPE: usize = 0x059_8d50;

    /// `clone(node, structure, &mut clone, allocator)`, and what makes the clone ready.
    pub const CLONE: usize = 0x19d_49e0;
    pub const CLONED: usize = 0x195_c2c0;
    pub const ALLOCATOR: usize = 0x697_35f0;
    pub const SHOW: usize = 0x0b8_44a0;
    /// `insert(grid, node, place)`.
    pub const INSERT: usize = 0x199_8580;
    /// The thread's allocator is another for a while; memory of that.
    pub const PUSH_ALLOCATOR: usize = 0x4fc_9930;
    pub const POP_ALLOCATOR: usize = 0x4fd_9d80;
    pub const ALLOCATE: usize = 0x4d9_c140;
    /// The questions the engine asks over everything else, and how one is asked.
    pub const ALERTS: usize = 0x9e2_4df8;
    pub const ASK: usize = 0x235_9940;
    /// The number of the language whose texts are loaded, and `number(&mut number, name)`.
    pub const LANGUAGE: usize = 0x6c3_2208;
    pub const NUMBER_OF: usize = 0x068_91d0;
}

const APPLY_TEXT: Function = Function { rva: 0x1f6_9aa0, entry: &[0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x28], rip_relative: &[] };
const LOOK_UP_TEXT: Function = Function { rva: 0x375_d280, entry: &[0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x40], rip_relative: &[] };
const EVENT: Function = Function { rva: 0x230_bb90, entry: &[0x56, 0x57, 0x48, 0x83, 0xec, 0x28], rip_relative: &[] };
const ANSWER: Function = Function { rva: 0x235_8620, entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54], rip_relative: &[] };

/// Ids of the engine's: the lower half is the application, the upper one the node.
const PAUSE: u32 = 0x770f_1a11;
const PAUSE_PAGE: u64 = 0xf513_ba6d_770f_1a11;
const PAUSE_GRID: u64 = 0x10e9_604e_770f_1a11;
const SETTINGS_ROW: u64 = 0xb662_fc4e_770f_1a11;
/// The part of a row that sends its event when the row is chosen.
const ACCEPTS: u32 = 0xc427_433c;
/// The palm behind a question.
const PALM: u64 = 0x2541_64d9_fc1f_dfb2;
/// The dark ground behind a question, and the answer yes.
const DARK: u32 = 0x9e28_94f1;
const YES: u32 = 0xbecd_815a;

/// A row of ours. Its number is its event, and makes the ids of its nodes others than those of the row it is cloned from.
struct Row {
    number: u32,
    /// Which of the [`Words`] it shows.
    label: usize,
    /// The node its text is drawn by, while it is there.
    text: AtomicUsize,
    /// The images of its icon, while they are there: of the row as it is, and as the chosen one.
    icon: [AtomicUsize; 2],
}

static SETTINGS: Row = Row { number: 0x564b_5345, label: 0, text: AtomicUsize::new(0), icon: [const { AtomicUsize::new(0) }; 2] };
static QUIT: Row = Row { number: 0x564b_5155, label: 1, text: AtomicUsize::new(0), icon: [const { AtomicUsize::new(0) }; 2] };

/// Our texts in a language: the two rows, and the question with its title before it and its answers yes and no behind it.
type Words = [&'static CStr; 6];

/// The languages the game speaks besides English, by its names for them.
#[rustfmt::skip]
const LANGUAGES: [(&CStr, Words); 11] = [
    (c"fr-FR", [c"Paramètres Vodka-Arc130V", c"Quitter le jeu", c"QUITTER LE JEU", c"Toute progression depuis la dernière sauvegarde sera perdue. Quitter le jeu ?", c"QUITTER", c"ANNULER"]),
    (c"it-IT", [c"Impostazioni Vodka-Arc130V", c"Esci dal gioco", c"ESCI DAL GIOCO", c"I progressi successivi all'ultimo salvataggio andranno persi. Uscire dal gioco?", c"ESCI", c"ANNULLA"]),
    (c"de-DE", [c"Vodka-Arc130V-Einstellungen", c"Spiel beenden", c"SPIEL BEENDEN", c"Alles seit dem letzten Speichern geht verloren. Spiel beenden?", c"BEENDEN", c"ABBRECHEN"]),
    (c"es-ES", SPANISH),
    (c"es-MX", SPANISH),
    (c"pt-BR", [c"Configurações do Vodka-Arc130V", c"Sair do jogo", c"SAIR DO JOGO", c"O progresso desde o último salvamento será perdido. Sair do jogo?", c"SAIR", c"CANCELAR"]),
    (c"pl-PL", [c"Ustawienia Vodka-Arc130V", c"Wyjdź z gry", c"WYJDŹ Z GRY", c"Postępy od ostatniego zapisu zostaną utracone. Wyjść z gry?", c"WYJDŹ", c"ANULUJ"]),
    (c"ru-RU", [c"Настройки Vodka-Arc130V", c"Выйти из игры", c"ВЫЙТИ ИЗ ИГРЫ", c"Всё, что сделано после последнего сохранения, будет потеряно. Выйти из игры?", c"ВЫЙТИ", c"ОТМЕНА"]),
    (c"ko-KR", [c"Vodka-Arc130V 설정", c"게임 종료", c"게임 종료", c"마지막 저장 이후의 진행 상황을 잃게 됩니다. 게임을 종료하시겠습니까?", c"종료", c"취소"]),
    (c"zh-SG", SIMPLIFIED),
    (c"zh-TW", TRADITIONAL),
];
const ENGLISH: Words = [c"Vodka-Arc130V Settings", c"Quit Game", c"QUIT GAME", c"What you did since the last save is lost. Quit the game?", c"QUIT", c"CANCEL"];
const SPANISH: Words = [c"Ajustes de Vodka-Arc130V", c"Salir del juego", c"SALIR DEL JUEGO", c"Se perderá el progreso desde el último guardado. ¿Salir del juego?", c"SALIR", c"CANCELAR"];
const SIMPLIFIED: Words = [c"Vodka-Arc130V 设置", c"退出游戏", c"退出游戏", c"上次保存之后的进度将会丢失。要退出游戏吗？", c"退出", c"取消"];
const TRADITIONAL: Words = [c"Vodka-Arc130V 設定", c"結束遊戲", c"結束遊戲", c"上次儲存之後的進度將會遺失。要結束遊戲嗎？", c"結束", c"取消"];

/// Our texts in the language the game speaks now (it can be another than the system's, and change while it runs).
fn words() -> &'static Words {
    let speaks = read::<u32>(BASE.load(Relaxed) + at::LANGUAGE);
    let number = |name: &CStr| {
        let mut number = 0;
        // SAFETY: the engine's function, which makes a number of a text.
        unsafe { engines::<extern "system" fn(&mut u32, *const i8)>(at::NUMBER_OF)(&mut number, name.as_ptr()) };
        number
    };
    LANGUAGES.iter().find(|(name, _)| speaks == Some(number(name))).map_or(&ENGLISH, |(_, words)| words)
}

/// The number of the first text of the question, in place of the engine's; the others follow.
const QUESTION: u32 = 0x564b_0800;

static BASE: AtomicUsize = AtomicUsize::new(0);
static ENGINES_TEXT: AtomicUsize = AtomicUsize::new(0);
static ENGINES_LOOK_UP: AtomicUsize = AtomicUsize::new(0);
static ENGINES_EVENT: AtomicUsize = AtomicUsize::new(0);
static ENGINES_ANSWER: AtomicUsize = AtomicUsize::new(0);
/// The question that is asked (nought: none).
static ASKED: AtomicU64 = AtomicU64::new(0);
/// The grid with our rows, and its children as they were before: the array, how many it has room for, how many there are. (That array is part of a
/// file the engine loaded, and must be the one it finds as the grid ends.)
static GRID: AtomicUsize = AtomicUsize::new(0);
static BEFORE: [AtomicUsize; 3] = [const { AtomicUsize::new(0) }; 3];

/// What shows the images of "Quit Game" and has the door by now.
static DOORS: [AtomicUsize; 2] = [const { AtomicUsize::new(0) }; 2];
/// A door and an arrow out of it, in a square of 24: one line all around, that goes to the arrow and back on itself.
const DOOR: [(f32, f32); 25] = [
    (9.0, 7.6), (9.0, 3.0), (21.0, 3.0), (21.0, 21.0), (9.0, 21.0), (9.0, 16.4), (11.0, 16.4), (11.0, 19.0), (19.0, 19.0),
    (19.0, 12.0), (14.0, 12.0), (14.0, 13.0), (5.4, 13.0), (7.2, 14.8), (5.8, 16.2), (1.8, 12.0), (5.8, 7.8), (7.2, 9.2),
    (5.4, 11.0), (14.0, 11.0), (14.0, 12.0), (19.0, 12.0), (19.0, 5.0), (11.0, 5.0), (11.0, 7.6),
];

/// Where things are in a node.
const PARENT: usize = 0x70;
const PARTS: usize = 0x78;
const ID: usize = 0x80;
const SIZE: usize = 0x118;
const PLACE: usize = 0x120;
/// What of it is to be worked out anew: here where it is, and its picture's size.
const FLAGS: usize = 0x14c;
const MOVED: u32 = 0x601;
const ROOM: usize = 0x168;
const COUNT: usize = 0x16c;
const CHILDREN: usize = 0x170;

/// What stands at an address, if anything can be read there: what looks like a pointer in a node need not be one.
fn read<T: Copy + Default>(at: usize) -> Option<T> {
    let mut value = T::default();
    // SAFETY: Windows copies what can be read, and says if it cannot; all callers ask for plain numbers.
    let went = unsafe { ReadProcessMemory(GetCurrentProcess(), at as *const _, (&raw mut value).cast(), size_of::<T>(), None) };
    (at >= 0x1_0000 && went.is_ok()).then_some(value)
}

fn is(node: usize, vtable: usize) -> bool {
    read::<usize>(node) == Some(BASE.load(Relaxed) + vtable)
}

/// The children of a node, with their places. (Only what names the node as its parent is one: other kinds of nodes have something else there.)
fn children(node: usize) -> Vec<(usize, usize)> {
    let count = read::<u32>(node + COUNT).unwrap_or(0) as usize;
    let child = |i| child_at(node, i).filter(|&child| read::<usize>(child + PARENT) == Some(node)).map(|child| (i, child));
    if count > 64 { Vec::new() } else { (0..count).filter_map(child).collect() }
}

fn child_at(node: usize, i: usize) -> Option<usize> {
    read::<usize>(read::<usize>(node + CHILDREN)? + i * 8)
}

/// The first node from `node` on that is meant, no deeper than `deep`.
fn find(node: usize, deep: usize, meant: &impl Fn(usize) -> bool) -> Option<usize> {
    if meant(node) {
        return Some(node);
    }
    children(node).into_iter().filter(|_| deep > 0).find_map(|(_, child)| find(child, deep - 1, meant))
}

/// Goes through a clone side by side with what it was made from: the clone's children do not name their parent yet.
fn both(from: usize, clone: usize, deep: usize, visit: &mut impl FnMut(usize, usize)) {
    visit(from, clone);
    for (i, child) in children(from).into_iter().filter(|_| deep > 0) {
        if let Some(twin) = child_at(clone, i)
            && read::<usize>(twin).is_some_and(|vtable| read(child) == Some(vtable))
        {
            both(child, twin, deep - 1, visit);
        }
    }
}

/// The part of a row that sends its event.
fn accepts(row: usize) -> Option<usize> {
    let parts = read::<usize>(row + PARTS)?;
    let (all, count) = (read::<usize>(parts)?, read::<u16>(parts + 8)?);
    (0..usize::from(count.min(32))).filter_map(|i| read::<usize>(all + i * 8)).find(|&p| is(p, at::BEHAVIOR_VTABLE) && read(p + 0x38) == Some(ACCEPTS))
}

/// A function of the engine's.
///
/// # Safety
/// `F` is the type of the function at `rva`.
unsafe fn engines<F: Copy>(rva: usize) -> F {
    const { assert!(size_of::<F>() == size_of::<usize>()) };
    // SAFETY: by contract.
    unsafe { std::mem::transmute_copy(&(BASE.load(Relaxed) + rva)) }
}

/// Clones the row for one of ours, which is not in the menu yet.
///
/// # Safety
/// `from` is the row "Settings" of the pause page that has just come up, on the engine's thread for that.
unsafe fn clone(from: usize, row: &Row) -> Result<usize, &'static str> {
    // SAFETY: by contract; the engine's functions as it calls them itself. What is written is in the clone, which nobody else knows of.
    unsafe {
        let allocator: usize = read(BASE.load(Relaxed) + at::ALLOCATOR).filter(|&a| a != 0).ok_or("there is no memory for menus")?;
        let structure: extern "system" fn(usize) -> usize = std::mem::transmute(read::<usize>(BASE.load(Relaxed) + at::ROW_VTABLE + 0x10).ok_or("no structure")?);
        let mut clone = 0usize;
        engines::<extern "system" fn(usize, usize, &mut usize, usize) -> u8>(at::CLONE)(from, structure(from), &mut clone, allocator);
        if clone == 0 || clone == from {
            return Err("the row cannot be cloned");
        }
        engines::<extern "system" fn(usize)>(at::CLONED)(clone);
        let text = find(from, 8, &|node| is(node, at::TEXT_VTABLE)).ok_or("the row has no text")?;
        let event = accepts(clone).ok_or("the row sends no event")?;
        let (mut ours, mut images) = (0, Vec::new());
        both(from, clone, 8, &mut |original, node| {
            if original == text {
                ours = node;
            }
            if is(node, at::IMAGE_VTABLE) {
                images.push((read::<u8>(node + 0x154) == Some(0), node));
            }
            if let Some(id) = read::<u64>(node + ID).filter(|&id| id as u32 == PAUSE) {
                ((node + ID) as *mut u64).write(id ^ u64::from(row.number) << 32);
            }
        });
        if ours == 0 {
            return Err("the clone has no text");
        }
        ((event + 0x78) as *mut u32).write(row.number);
        engines::<extern "system" fn(usize, u8)>(at::SHOW)(clone, 1);
        row.text.store(ours, Release);
        // (The row that is cloned is not the chosen one: what it shows is the icon for that.)
        images.sort_by_key(|&(hidden, _)| hidden);
        for (place, image) in row.icon.iter().zip(images.iter().map(|&(_, node)| node).chain([0, 0])) {
            place.store(image, Release);
        }
        DOORS.iter().for_each(|door| door.store(0, Release));
        Ok(clone)
    }
}

/// Room for `more` children in the grid. (The engine would free the array it has, which it must not.)
///
/// # Safety
/// `grid` is a grid of the engine's, on its thread.
unsafe fn make_room(grid: usize, more: usize) -> Result<(), &'static str> {
    let (Some(room), Some(count), Some(old)) = (read::<u32>(grid + ROOM), read::<u32>(grid + COUNT), read::<usize>(grid + CHILDREN)) else {
        return Err("the grid cannot be read");
    };
    let (room, count) = (room as usize, count as usize);
    if count + more <= room {
        return Ok(());
    }
    let larger = (count + more + 2).max(16);
    // SAFETY: by contract; the allocator is the one the engine takes for such arrays, and the old one stays as it is.
    unsafe {
        let mut before = [0usize; 4];
        engines::<extern "system" fn(*mut usize, u32)>(at::PUSH_ALLOCATOR)(before.as_mut_ptr(), 0);
        let new = engines::<extern "system" fn(usize, usize) -> usize>(at::ALLOCATE)(8, larger * 8);
        engines::<extern "system" fn(usize)>(at::POP_ALLOCATOR)(before[0]);
        if new == 0 {
            return Err("there is no memory for more rows");
        }
        std::ptr::copy_nonoverlapping(old as *const usize, new as *mut usize, count);
        for (place, value) in BEFORE.iter().zip([old, room, count]) {
            place.store(value, Relaxed);
        }
        GRID.store(grid, Release);
        ((grid + CHILDREN) as *mut usize).write(new);
        ((grid + ROOM) as *mut u32).write(larger as u32);
    }
    Ok(())
}

/// Puts our rows into the pause menu: the settings below the game's, the end last.
///
/// # Safety
/// `page` is the pause page that has just come up, on the engine's thread for that.
unsafe fn fill(page: usize) -> Result<(), &'static str> {
    let grid = find(page, 10, &|node| is(node, at::GRID_VTABLE) && read(node + ID) == Some(PAUSE_GRID)).ok_or("the pause page has no list")?;
    let rows = children(grid);
    let id = |row: usize| read::<u64>(row + ID);
    if rows.iter().any(|&(_, row)| id(row) == Some(SETTINGS_ROW ^ u64::from(SETTINGS.number) << 32)) {
        return Ok(());
    }
    let &(place, settings) = rows.iter().find(|&&(_, row)| is(row, at::ROW_VTABLE) && id(row) == Some(SETTINGS_ROW)).ok_or("there is no row \"Settings\"")?;
    // SAFETY: by contract.
    unsafe {
        let (first, last) = (clone(settings, &SETTINGS)?, clone(settings, &QUIT)?);
        make_room(grid, 2)?;
        let insert = engines::<extern "system" fn(usize, usize, i32) -> u8>(at::INSERT);
        insert(grid, first, place as i32 + 1);
        insert(grid, last, -1);
    }
    Ok(())
}

extern "system" fn page_attached(page: usize) {
    // SAFETY: the engine's function with what it was called with.
    unsafe { engines::<extern "system" fn(usize)>(at::PAGE_ATTACHED.1)(page) };
    if read(page + ID) == Some(PAUSE_PAGE) {
        // SAFETY: the engine is in the middle of bringing this page up.
        match unsafe { fill(page) } {
            Ok(()) => tracing::debug!("the pause menu has our rows"),
            Err(why) => tracing::warn!("the pause menu is without our settings and Quit Game: {why}"),
        }
    }
}

extern "system" fn grid_ends(grid: usize, flags: u32) -> usize {
    if grid != 0 && GRID.compare_exchange(grid, 0, AcqRel, Relaxed).is_ok() {
        let [old, room, count] = [0, 1, 2].map(|i| BEFORE[i].load(Relaxed));
        // SAFETY: the grid is still whole, and these are its own.
        unsafe {
            ((grid + CHILDREN) as *mut usize).write(old);
            ((grid + COUNT) as *mut u32).write(count as u32);
            ((grid + ROOM) as *mut u32).write(room as u32);
        }
        for row in [&SETTINGS, &QUIT] {
            row.text.store(0, Release);
            row.icon.iter().for_each(|image| image.store(0, Release));
        }
    }
    // SAFETY: the engine's function with what it was called with.
    unsafe { engines::<extern "system" fn(usize, u32) -> usize>(at::GRID_ENDS.1)(grid, flags) }
}

/// The door as a shape of the engine's, for an image of this size.
///
/// # Safety
/// On the engine's thread for its menus; the shape is for [`at::SET_SHAPE`].
unsafe fn door([width, height]: [f32; 2], colour: u32) -> Option<usize> {
    let base = BASE.load(Relaxed);
    let heap = read::<usize>(base + at::SHAPE_HEAP)?;
    let functions = read::<usize>(heap)?;
    let (allocate, reallocate) = (read::<usize>(functions + 0x50)?, read::<usize>(functions + 0x58)?);
    let scale = width.min(height) * 0.78 / 24.0;
    let at = |(x, y): (f32, f32)| ((width / 2.0 + (x - 12.0) * scale) * 20.0, (height / 2.0 + (y - 12.0) * scale) * 20.0);
    // SAFETY: the engine's functions as it makes such a shape itself (`+0x5987d0`); the shape is new and nobody else's yet.
    unsafe {
        let allocate: extern "system" fn(usize, usize, usize) -> usize = std::mem::transmute(allocate);
        let reallocate: extern "system" fn(usize, usize, usize) -> usize = std::mem::transmute(reallocate);
        let shape = Some(allocate(heap, 0x80, 0)).filter(|&shape| shape != 0)?;
        std::ptr::write_bytes(shape as *mut u8, 0, 0x80);
        (shape as *mut usize).write(base + at::SHAPE_VTABLE);
        ((shape + 8) as *mut u32).write(1);
        ((shape + 0x48) as *mut usize).write(shape + 0x68);
        engines::<extern "system" fn(usize, usize, usize)>(at::FILLS)(shape + 0x18, shape + 0x18, 1);
        let fill = read::<usize>(shape + 0x18).filter(|&fill| fill != 0)?;
        (fill as *mut u32).write(colour);
        ((fill + 8) as *mut usize).write(0);
        engines::<extern "system" fn(usize, u32, u32)>(at::START_PATH)(shape, 1, 0);
        let line_to = engines::<extern "system" fn(usize, f32, f32)>(at::LINE_TO);
        let (x, y) = at(DOOR[0]);
        engines::<extern "system" fn(usize, f32, f32)>(at::MOVE_TO)(shape, x, y);
        for (x, y) in DOOR[1..].iter().chain(&DOOR[..1]).map(|&corner| at(corner)) {
            line_to(shape, x, y);
        }
        // The path's end: one more byte in its data (where, how many, room for how many).
        let [mut data, count, room] = read::<[usize; 3]>(shape + 0x68)?;
        if count == room {
            data = Some(reallocate(heap, data, room + 4)).filter(|&data| data != 0)?;
            ((shape + 0x68) as *mut usize).write(data);
            ((shape + 0x78) as *mut usize).write(room + 4);
        }
        ((data + count) as *mut u8).write(6);
        ((shape + 0x70) as *mut usize).write(count + 1);
        ((shape + 0x10) as *mut u32).write(5);
        Some(shape)
    }
}

/// Makes an image cover the page it is on, from the lower right corner: it is drawn for 16:9, and would end above the lower edge of a higher screen.
///
/// # Safety
/// `node` is an image of the engine's, on the thread that draws it.
unsafe fn cover(node: usize) {
    let size = |node: usize| read::<[f32; 2]>(node + SIZE).filter(|size| size.iter().all(|&s| s > 1.0));
    let Some((own, page)) = size(node).zip(read(node + PARENT).and_then(size)) else { return };
    let larger = (page[0] / own[0]).max(page[1] / own[1]);
    if larger < 1.001 {
        return;
    }
    let own = own.map(|s| s * larger);
    // SAFETY: by contract; the fields are what the engine's own functions for a node's size and place write.
    unsafe {
        ((node + SIZE) as *mut [f32; 2]).write(own);
        ((node + PLACE) as *mut [f32; 2]).write([page[0] - own[0], page[1] - own[1]]);
        *((node + FLAGS) as *mut u32) |= MOVED;
    }
}

extern "system" fn image_drawn(node: usize, shown: usize, dirty: usize) {
    if node != 0 && read(node + ID) == Some(PALM) {
        // SAFETY: the engine's call with an image of its own.
        unsafe { cover(node) };
    }
    let Some(chosen) = QUIT.icon.iter().position(|image| node != 0 && image.load(Acquire) == node) else {
        // SAFETY: the engine's function with what it was called with.
        return unsafe { engines::<extern "system" fn(usize, usize, usize)>(at::IMAGE_DRAWN.1)(node, shown, dirty) };
    };
    // SAFETY: the engine's functions as its own for images calls them, with the door in the picture's place.
    unsafe {
        engines::<extern "system" fn(usize, usize, usize)>(at::NODE_DRAWN)(node, shown, dirty);
        if shown == 0 || engines::<extern "system" fn(usize) -> u8>(at::IS_SHOWN)(shown) == 0 {
            return;
        }
        // (Drawn already, and neither its size nor its picture changed.)
        if DOORS[chosen].load(Acquire) == shown && read::<u8>(node + 0x14d).is_some_and(|changed| changed & 6 == 0) {
            return;
        }
        let Some(size) = read::<[f32; 2]>(engines::<extern "system" fn(usize) -> usize>(at::SIZE)(node)).filter(|size| size.iter().all(|&s| s > 1.0)) else {
            return;
        };
        if let Some(door) = door(size, [0xffff_ffff, 0xff00_0000][chosen]) {
            engines::<extern "system" fn(usize, usize)>(at::SET_SHAPE)(shown, door);
            DOORS[chosen].store(shown, Release);
        }
    }
}

/// The text a node of ours shows in place of the one it was cloned with.
fn label(node: usize) -> Option<&'static CStr> {
    [&SETTINGS, &QUIT].into_iter().find(|row| node != 0 && row.text.load(Acquire) == node).map(|row| words()[row.label])
}

extern "system" fn apply_text(node: usize, shown: usize, text: *const i8, dirty: u32) {
    let text = label(node).map_or(text, CStr::as_ptr);
    // SAFETY: the engine's function; a text of ours is there for good.
    unsafe { std::mem::transmute::<usize, extern "system" fn(usize, usize, *const i8, u32)>(ENGINES_TEXT.load(Acquire))(node, shown, text, dirty) }
}

extern "system" fn look_up_text(of: usize, number: u32, flag: u32) -> *const i8 {
    if let Some(text) = words()[2..].get(number.wrapping_sub(QUESTION) as usize) {
        return text.as_ptr();
    }
    // SAFETY: the engine's function with what it was called with.
    unsafe { std::mem::transmute::<usize, extern "system" fn(usize, u32, u32) -> *const i8>(ENGINES_LOOK_UP.load(Acquire))(of, number, flag) }
}

/// Asks whether the game is to end. (Without the question it does not: what is not saved would be gone.)
fn ask() {
    if ASKED.load(Acquire) != 0 {
        return;
    }
    let Some(alerts) = read::<usize>(BASE.load(Relaxed) + at::ALERTS).filter(|&a| a != 0) else {
        return tracing::warn!("the game cannot ask whether to quit");
    };
    // The texts of up to five buttons, and which of them have to be held.
    let buttons = [QUESTION + 2, QUESTION + 3, 0, 0, 0, 0];
    // SAFETY: the engine's function as it calls it itself, on the thread of its menus.
    let asked = unsafe { engines::<extern "system" fn(usize, u32, u32, &[u32; 6], u32) -> u64>(at::ASK)(alerts, QUESTION, QUESTION + 1, &buttons, DARK) };
    ASKED.store(asked, Release);
}

extern "system" fn answer(alerts: usize, given: usize) {
    let asked = ASKED.load(Acquire);
    let ours = asked != 0 && read(given + 8) == Some(asked);
    let quits = ours && read(given + 0x10) == Some(YES);
    if ours {
        ASKED.store(0, Release);
    }
    // SAFETY: the engine's function with what it was called with.
    unsafe { std::mem::transmute::<usize, extern "system" fn(usize, usize)>(ENGINES_ANSWER.load(Acquire))(alerts, given) };
    if quits {
        crate::system::end("the player quits from the pause menu");
    }
}

extern "system" fn event(number: *const u32, flow: usize, flags: u32) -> u32 {
    /// A row was chosen (and not only looked at).
    const CHOSEN: u32 = 0x48;
    // SAFETY: the engine's own argument.
    let chosen = if number.is_null() || flags & CHOSEN == 0 { 0 } else { unsafe { number.read() } };
    if chosen == SETTINGS.number {
        crate::panels::open_settings();
        return 1;
    }
    if chosen == QUIT.number {
        ask();
        return 1;
    }
    // SAFETY: the engine's function with what it was called with.
    unsafe { std::mem::transmute::<usize, extern "system" fn(*const u32, usize, u32) -> u32>(ENGINES_EVENT.load(Acquire))(number, flow, flags) }
}

/// Puts `ours` into a table of functions of the engine's.
///
/// # Safety
/// See [`super::install`]; `ours` has the signature of the function there.
unsafe fn instead(base: usize, (entry, engines): (usize, usize), ours: usize, what: &str) -> Result<(), String> {
    // SAFETY: by contract; what stands there is compared.
    unsafe { super::change(base, entry, &(base + engines).to_le_bytes(), &ours.to_le_bytes(), what) }
}

/// # Safety
/// See [`super::install`].
pub(super) unsafe fn install(base: usize) -> Result<(), String> {
    BASE.store(base, Release);
    // SAFETY: by contract. The page comes last: without all of the others it gets no rows.
    unsafe {
        super::before(base, &APPLY_TEXT, apply_text as *const () as usize, &ENGINES_TEXT, "the texts of menus")?;
        super::before(base, &LOOK_UP_TEXT, look_up_text as *const () as usize, &ENGINES_LOOK_UP, "the game's texts")?;
        super::before(base, &EVENT, event as *const () as usize, &ENGINES_EVENT, "the events of menus")?;
        super::before(base, &ANSWER, answer as *const () as usize, &ENGINES_ANSWER, "the answers to questions")?;
        instead(base, at::GRID_ENDS, grid_ends as *const () as usize, "the end of a list in a menu")?;
        instead(base, at::IMAGE_DRAWN, image_drawn as *const () as usize, "the images of menus")?;
        instead(base, at::PAGE_ATTACHED, page_attached as *const () as usize, "the pages of menus")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A node of the test's: as many bytes as a node's fields need, with the children it is given.
    struct Node(Box<[usize; 0x40]>, #[allow(dead_code)] Box<[usize]>);

    impl Node {
        fn new(vtable: usize, id: u64, children: &[&Node]) -> Node {
            let all: Box<[usize]> = children.iter().map(|child| child.at()).collect();
            let mut node = Box::new([0usize; 0x40]);
            (node[0], node[ID / 8]) = (vtable, id as usize);
            (node[ROOM / 8], node[CHILDREN / 8]) = (all.len() << 32 | all.len(), all.as_ptr() as usize);
            let at = node.as_ptr() as usize;
            for child in children {
                // SAFETY: a node of the test's, alive.
                unsafe { ((child.at() + PARENT) as *mut usize).write(at) };
            }
            Node(node, all)
        }

        fn at(&self) -> usize {
            self.0.as_ptr() as usize
        }
    }

    #[test]
    fn a_node_is_found_and_a_clone_gone_through_beside_it() {
        let (text, other) = (Node::new(1, 7, &[]), Node::new(2, 8, &[]));
        let row = Node::new(3, 9, &[&other, &text]);
        let page = Node::new(4, 10, &[&row]);
        let id = |wanted: u64| move |node: usize| read::<u64>(node + ID) == Some(wanted);
        assert_eq!(find(page.at(), 8, &id(7)), Some(text.at()));
        assert_eq!((find(page.at(), 1, &id(7)), find(page.at(), 8, &id(11))), (None, None));
        // The clone's children have no parent yet, and one of another kind is not taken for the same.
        let (twin, stranger) = (Node::new(1, 7, &[]), Node::new(5, 8, &[]));
        let clone = Node::new(3, 9, &[&stranger, &twin]);
        for child in [&twin, &stranger] {
            unsafe { ((child.at() + PARENT) as *mut usize).write(0) };
        }
        let mut seen = Vec::new();
        both(row.at(), clone.at(), 8, &mut |from, to| seen.push((from, to)));
        assert_eq!(seen, [(row.at(), clone.at()), (text.at(), twin.at())]);
    }

    #[test]
    fn what_cannot_be_read_is_nothing() {
        assert_eq!((read::<u64>(0), read::<u64>(0x1_0000), read::<u32>(usize::MAX - 8)), (None, None, None));
        assert!(children(0x20_0000_0000).is_empty() && accepts(8).is_none() && label(0).is_none());
    }
}
