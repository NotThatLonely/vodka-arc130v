//! What a hand-written program reads, out of its disassembly by dxc.
//!
//! Also part of the build script of `vodka.exe` (`apps/larp/build.rs`), which asks for the programs that are shipped: players have no dxc.
//! So nothing but `std` here.
use std::collections::{BTreeSet, HashMap};
use std::path::Path;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Reads {
    /// Registers of space 1 it binds: `t`, `u`.
    pub binds: [BTreeSet<u8>; 2],
    /// Word of `b0`, entry of the table it names.
    pub numbers: Vec<(u32, u32)>,
    /// How many words of its tables are at places it works out.
    pub computed: usize,
}

/// The hash in a compiled program's header, which is of everything behind it.
pub fn digest(code: &[u8]) -> Option<String> {
    let hash = code.get(4..20).filter(|h| code.starts_with(b"DXBC") && h.iter().any(|&b| b != 0))?;
    Some(hash.iter().map(|b| format!("{b:02x}")).collect())
}

/// Has `dxc` say what the program in the file reads.
pub fn ask(dxc: &Path, file: &Path) -> Result<Reads, String> {
    let said = std::process::Command::new(dxc).arg("-dumpbin").arg(file).output().map_err(|e| format!("{}: {e}", dxc.display()))?;
    if !said.status.success() {
        return Err(String::from_utf8_lossy(&said.stderr).into_owned());
    }
    Ok(numbers(&String::from_utf8_lossy(&said.stdout)))
}

/// A line of the list `vodka.exe` carries: the digest, t, u, word:entry of each number, and how many are worked out. [`parse`] reads it.
#[allow(dead_code, reason = "the build script writes, the program reads")]
pub fn line(digest: &str, r: &Reads) -> String {
    let all = |b: &BTreeSet<u8>| b.iter().map(u8::to_string).collect::<Vec<_>>().join(",");
    let numbers = r.numbers.iter().map(|(w, e)| format!("{w}:{e}")).collect::<Vec<_>>().join(",");
    format!("{digest} {} {} {numbers} {}", all(&r.binds[0]), all(&r.binds[1]), r.computed)
}

#[allow(dead_code, reason = "the build script writes, the program reads")]
pub fn parse(line: &str) -> Option<(&str, Reads)> {
    let [digest, t, u, numbers, computed] = line.split(' ').collect::<Vec<_>>().try_into().ok()?;
    let all = |l: &str| l.split(',').filter(|w| !w.is_empty()).map(|w| w.parse().ok()).collect::<Option<BTreeSet<u8>>>();
    let numbers = numbers.split(',').filter(|w| !w.is_empty()).map(|w| w.split_once(':').and_then(|(w, e)| Some((w.parse().ok()?, e.parse().ok()?))));
    Some((digest, Reads { binds: [all(t)?, all(u)?], numbers: numbers.collect::<Option<_>>()?, computed: computed.parse().ok()? }))
}

/// Out of a program's disassembly: the registers of space 1 it binds (`t`, `u`), and the entries (the word of `b0` that names the table, entry)
/// whose word from t252 it never asks for its top bit, so that it understands a view's number and no short address; and how many such words it
/// reads at places it works out.
fn numbers(text: &str) -> Reads {
    let code: HashMap<&str, &str> =
        text.lines().filter_map(|l| l.trim().split_once(" = ")).filter(|(n, _)| n.starts_with('%')).map(|(n, op)| (n, op.split("  ;").next().unwrap_or(op))).collect();
    let mut binds: [BTreeSet<u8>; 2] = Default::default();
    for op in code.values().filter(|op| op.contains("@dx.op.createHandleFromBinding(")) {
        if let Some((low, _, 1, class @ 0..=1)) = bound(op) {
            binds[class as usize].insert(low as u8);
        }
    }
    // Everything a word goes into unchanged, and whether its top bit is asked for there.
    let asked = |word: &str| {
        let mut all = vec![word];
        let mut at = 0;
        while at < all.len() {
            let from = all[at];
            at += 1;
            for (&name, op) in &code {
                if !words_of(op).any(|w| w == from) {
                    continue;
                }
                if *op == format!("icmp slt i32 {from}, 0")
                    || *op == format!("icmp sgt i32 {from}, -1")
                    || *op == format!("lshr i32 {from}, 31")
                    || *op == format!("and i32 {from}, -2147483648")
                {
                    return true;
                }
                if op.starts_with("phi ") && !all.contains(&name) {
                    all.push(name);
                }
            }
        }
        false
    };
    let mut computed = 0;
    let mut only: BTreeSet<(u32, u32)> = BTreeSet::new();
    let mut both: BTreeSet<(u32, u32)> = BTreeSet::new();
    for (name, op) in &code {
        let Some(args) = op.contains("@dx.op.rawBufferLoad.i32(").then(|| arguments(op)) else { continue };
        if !matches!(binding(&code, args[1]), Some((252, _, 1, 0))) {
            continue;
        }
        let places = places(&code, args[2], 0);
        computed += usize::from(places.is_empty());
        for (field, word) in code.iter().filter_map(|(n, op)| Some((op.strip_prefix(&format!("extractvalue %dx.types.ResRet.i32 {name}, "))?, *n))) {
            let field: u32 = field.trim().parse().unwrap_or(0);
            let to = if asked(word) { &mut both } else { &mut only };
            to.extend(places.iter().map(|&p| p / 4 + field).filter(|p| p >> ENTRIES != 0).map(|p| ((p >> ENTRIES) - 1, p & ((1 << ENTRIES) - 1))));
        }
    }
    Reads { binds, numbers: only.difference(&both).copied().collect(), computed }
}

/// In [`places`] word w of `b0` stands for the table that begins at entry (w + 1) << this.
const ENTRIES: u32 = 12;

/// The values `value` can have with the words of `b0` as [`ENTRIES`] says; none where it depends on anything else.
fn places(code: &HashMap<&str, &str>, value: &str, depth: u32) -> BTreeSet<u32> {
    if let Ok(n) = value.parse::<i64>() {
        return [n as u32].into();
    }
    let Some(op) = code.get(value).filter(|_| depth < 24) else { return BTreeSet::new() };
    let of = |v: &str| places(code, v, depth + 1);
    let both = |a: &str, b: &str, f: &dyn Fn(u32, u32) -> u32| -> BTreeSet<u32> {
        let (a, b) = (of(a), of(b));
        a.iter().flat_map(|&a| b.iter().map(move |&b| (a, b))).map(|(a, b)| f(a, b)).collect()
    };
    let any = |all: Vec<&str>| {
        let all: Vec<BTreeSet<u32>> = all.into_iter().map(of).collect();
        if all.iter().any(BTreeSet::is_empty) { BTreeSet::new() } else { all.into_iter().flatten().collect() }
    };
    let words: Vec<&str> = words_of(op).collect();
    match words[0] {
        "add" | "sub" | "mul" | "shl" | "lshr" | "and" | "or" | "xor" => {
            let [a, b] = [words[words.len() - 2], words[words.len() - 1]];
            match words[0] {
                "add" => both(a, b, &u32::wrapping_add),
                "sub" => both(a, b, &u32::wrapping_sub),
                "mul" => both(a, b, &u32::wrapping_mul),
                "shl" => both(a, b, &u32::wrapping_shl),
                "lshr" => both(a, b, &u32::wrapping_shr),
                "and" => both(a, b, &|a, b| a & b),
                "or" => both(a, b, &|a, b| a | b),
                _ => both(a, b, &|a, b| a ^ b),
            }
        }
        "bitcast" => of(words[2]),
        "select" => any(vec![words[4], words[6]]),
        "phi" => any(op.split('[').skip(1).filter_map(|w| w.split(',').next()).map(str::trim).collect()),
        "call" if op.contains("@dx.op.waveReadLaneFirst.i32(") => of(arguments(op)[1]),
        "call" if op.contains("@dx.op.binary.i32(i32 40,") => both(arguments(op)[1], arguments(op)[2], &u32::min),
        "extractvalue" => {
            let (from, field) = (words[2], words[3]);
            let Some(load) = code.get(from).filter(|l| l.contains("@dx.op.cbufferLoadLegacy.")) else { return BTreeSet::new() };
            let args = arguments(load);
            match (binding(code, args[1]), args[2].parse::<u32>(), field.parse::<u32>()) {
                (Some((0, _, 0, 2)), Ok(row), Ok(field)) => [(4 * row + field + 1) << (ENTRIES + 5)].into(),
                _ => BTreeSet::new(),
            }
        }
        _ => BTreeSet::new(),
    }
}

fn words_of(op: &str) -> impl Iterator<Item = &str> {
    op.split([' ', ',', '(', ')', '[', ']']).filter(|w| !w.is_empty())
}

/// The values a call is given. (One in braces comes in pieces: nobody asks for those behind it.)
fn arguments(op: &str) -> Vec<&str> {
    let inner = op.split_once('(').map_or("", |o| o.1).trim_end().trim_end_matches(')');
    inner.split(", ").map(|a| a.rsplit(' ').next().unwrap_or(a)).collect()
}

/// The registers from, to, the space and the class (0 `t`, 1 `u`, 2 `b`, 3 `s`) of a `createHandleFromBinding`.
fn bound(op: &str) -> Option<(u32, u32, u32, u32)> {
    let inside = op.split_once("ResBind {")?.1.split_once('}')?.0;
    let mut n = inside.split(',').map(|w| w.trim().rsplit(' ').next().and_then(|w| w.parse().ok()));
    Some((n.next()??, n.next()??, n.next()??, n.next()??))
}

/// [`bound`] of the binding the handle `value` is for.
fn binding(code: &HashMap<&str, &str>, value: &str) -> Option<(u32, u32, u32, u32)> {
    let op = code.get(value)?;
    if op.contains("@dx.op.annotateHandle(") { binding(code, arguments(op)[1]) } else { bound(op) }
}

#[cfg(test)]
mod tests {
    use super::{Reads, line, numbers, parse};

    #[test]
    fn the_words_taken_as_numbers_only_are_told_from_those_that_may_be_addresses() {
        let text = "
  %1 = call %dx.types.Handle @dx.op.createHandleFromBinding(i32 217, %dx.types.ResBind { i32 252, i32 252, i32 1, i8 0 }, i32 252, i1 false)  ; x
  %2 = call %dx.types.Handle @dx.op.createHandleFromBinding(i32 217, %dx.types.ResBind { i32 0, i32 0, i32 0, i8 2 }, i32 0, i1 false)  ; x
  %3 = call %dx.types.Handle @dx.op.annotateHandle(i32 216, %dx.types.Handle %2, %dx.types.ResourceProperties { i32 13, i32 32 })  ; x
  %4 = call %dx.types.CBufRet.i32 @dx.op.cbufferLoadLegacy.i32(i32 59, %dx.types.Handle %3, i32 1)  ; x
  %5 = extractvalue %dx.types.CBufRet.i32 %4, 2
  %6 = add i32 %5, 64
  %7 = lshr i32 %6, 5
  %8 = shl nuw nsw i32 %7, 2
  %9 = call i32 @dx.op.binary.i32(i32 40, i32 %8, i32 2147483584)  ; UMin(a,b)
  %10 = call %dx.types.ResRet.i32 @dx.op.rawBufferLoad.i32(i32 139, %dx.types.Handle %1, i32 %9, i32 undef, i8 1, i32 4)  ; x
  %11 = extractvalue %dx.types.ResRet.i32 %10, 0
  %12 = call i32 @dx.op.binary.i32(i32 40, i32 %11, i32 999999)  ; UMin(a,b)
  %13 = add i32 %5, 352
  %14 = lshr i32 %13, 5
  %15 = shl nuw nsw i32 %14, 2
  %16 = call %dx.types.ResRet.i32 @dx.op.rawBufferLoad.i32(i32 139, %dx.types.Handle %1, i32 %15, i32 undef, i8 1, i32 4)  ; x
  %17 = extractvalue %dx.types.ResRet.i32 %16, 0
  %18 = icmp slt i32 %17, 0
";
        let reads = numbers(text);
        let digest = "00112233445566778899aabbccddeeff";
        assert_eq!(parse(&line(digest, &reads)), Some((digest, reads.clone())));
        assert_eq!(parse(&line(digest, &Reads::default())), Some((digest, Reads::default())));
        assert_eq!(parse("00 252"), None);
        let Reads { binds, numbers, computed } = reads;
        assert!(binds[0].contains(&252) && binds[1].is_empty());
        // Entry 2 of the table word 6 names is clamped to the heap and used; entry 11 is asked whether it is an address.
        assert_eq!((numbers, computed), (vec![(6, 2)], 0));
    }
}
