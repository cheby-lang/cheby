//! The symbol registry (plan §4.3.3): every C-ABI symbol generated code
//! imports, with its address, for the JIT to resolve (E5). Taking the
//! addresses here also keeps the linker from dropping them.
//!
//! [`symbols`] lists the runtime's own symbols first, in the order of
//! [`sym::ALL`], then every kernel module's kernels. Each kernel module
//! (`io`, `num`, `bigint`, `list`, which also holds `std::heap`'s, `text`, `bytes`,
//! `env`, `hamt`, `consteval`, `fiber_ops`, `random`, `runtime_info`,
//! `time`, `net`, `file`, `http`, `process`, `context`, `option`, `digest`, `property`) registers its kernels through its own `kernels`
//! function and names the std modules it implements completely in its
//! `COMPLETE`, so kernel packages never edit this file.
//!
//! A module that defines runtime kinds (`layout::register_builtin`, ids
//! 26-63) also registers them from its `kernels` function: the JIT calls
//! [`symbols`] before any code runs, so a static object of such a kind
//! (the empty list) is known to the layout table before generated code
//! can `dup` or print it.

use std::ptr;

use crate::abi::sym;
use crate::alloc::cheby_rt_alloc;
use crate::alloc::slow::{
    cheby_rt_alloc_miss_slow, cheby_rt_alloc_slow, cheby_rt_drop_saving, cheby_rt_free_unique_slow,
    cheby_rt_reuse_hit,
};
use crate::consteval::{cheby_rt_const_missing, cheby_rt_effect_check, cheby_rt_unresolved};
use crate::fiber_ops::scope::{cheby_rt_scope_close, cheby_rt_scope_open};
use crate::hamt::{
    cheby_rt_map_find, cheby_rt_map_slot_take, cheby_rt_map_upsert, cheby_rt_map_upsert_found,
    cheby_rt_map_upsert_store, cheby_rt_map_value_at, cheby_rt_map_with_values,
};
use crate::helpers::{
    cheby_rt_box_f32, cheby_rt_box_f64, cheby_rt_box_i64, cheby_rt_box_u64, cheby_rt_debug,
    cheby_rt_equal, cheby_rt_fmod_f32, cheby_rt_fmod_f64, cheby_rt_fn_wrap, cheby_rt_fn_wrapped,
    cheby_rt_str_append, cheby_rt_str_eq, cheby_rt_str_with_capacity,
};
use crate::list::{
    cheby_rt_buffer_finish, cheby_rt_buffer_step, cheby_rt_heap_heapify, cheby_rt_heap_list_start,
    cheby_rt_heap_pop, cheby_rt_heap_push, cheby_rt_heap_step, cheby_rt_list_append,
    cheby_rt_list_get, cheby_rt_list_length, cheby_rt_list_prepend, cheby_rt_list_push,
    cheby_rt_list_set, cheby_rt_list_slice, cheby_rt_list_slice_owned, cheby_rt_list_uncons,
    cheby_rt_list_uncons_owned, cheby_rt_sort_start, cheby_rt_static_empty_list,
};
use crate::object::{
    cheby_rt_static_equal, cheby_rt_static_err_nil, cheby_rt_static_false, cheby_rt_static_greater,
    cheby_rt_static_less, cheby_rt_static_nil, cheby_rt_static_none, cheby_rt_static_true,
};
use crate::panic::{cheby_rt_panic, cheby_rt_stack_slow, cheby_rt_stack_slow_frame};
use crate::rc::{cheby_rt_drop, cheby_rt_dup};
use crate::reuse::{
    cheby_rt_alloc_miss, cheby_rt_alloc_reuse_checked, cheby_rt_drop_reuse_checked,
    cheby_rt_free_unique, cheby_rt_release_fields,
};
use crate::sched::blocking::cheby_rt_blocking_call;
use crate::text::kernels::{cheby_rt_split_next, cheby_rt_split_part};
use crate::unwind::entry_slow::{cheby_rt_stack_slow_frame_unwind, cheby_rt_stack_slow_unwind};
use crate::{
    bigint, bytes, consteval, context, desc, env, fiber_ops, file, hamt, io, list, net, num,
    random, runtime_info, text, time,
};

/// The address of a static object.
fn data<T>(object: &'static T) -> *const u8 {
    ptr::from_ref(object).cast::<u8>()
}

/// The runtime's helpers and static objects, in the order of [`sym::ALL`]
/// up to the builtin nominal descriptors, which [`desc::symbols`] lists.
#[expect(
    clippy::as_conversions,
    reason = "taking the address of a function needs an `as` cast"
)]
#[expect(
    clippy::too_many_lines,
    reason = "one entry per runtime symbol, in the order of `sym::ALL`"
)]
fn runtime_symbols() -> [(&'static str, *const u8); 74] {
    [
        (sym::ALLOC, cheby_rt_alloc as *const u8),
        (sym::DUP, cheby_rt_dup as *const u8),
        (sym::DROP, cheby_rt_drop as *const u8),
        (sym::PANIC, cheby_rt_panic as *const u8),
        (sym::STACK_SLOW, cheby_rt_stack_slow as *const u8),
        (sym::STATIC_NIL, data(&cheby_rt_static_nil)),
        (sym::STATIC_FALSE, data(&cheby_rt_static_false)),
        (sym::STATIC_TRUE, data(&cheby_rt_static_true)),
        (sym::STATIC_LESS, data(&cheby_rt_static_less)),
        (sym::STATIC_EQUAL, data(&cheby_rt_static_equal)),
        (sym::STATIC_GREATER, data(&cheby_rt_static_greater)),
        (sym::STATIC_NONE, data(&cheby_rt_static_none)),
        (
            sym::STR_WITH_CAPACITY,
            cheby_rt_str_with_capacity as *const u8,
        ),
        (sym::STR_APPEND, cheby_rt_str_append as *const u8),
        (sym::STR_EQ, cheby_rt_str_eq as *const u8),
        (sym::LIST_PUSH, cheby_rt_list_push as *const u8),
        (sym::LIST_APPEND, cheby_rt_list_append as *const u8),
        (sym::LIST_LENGTH, cheby_rt_list_length as *const u8),
        (sym::LIST_GET, cheby_rt_list_get as *const u8),
        (sym::LIST_SLICE, cheby_rt_list_slice as *const u8),
        (sym::STATIC_EMPTY_LIST, data(&cheby_rt_static_empty_list)),
        (sym::EQUAL, cheby_rt_equal as *const u8),
        (sym::DEBUG, cheby_rt_debug as *const u8),
        (sym::EFFECT_CHECK, cheby_rt_effect_check as *const u8),
        (sym::BOX_I64, cheby_rt_box_i64 as *const u8),
        (sym::BOX_U64, cheby_rt_box_u64 as *const u8),
        (sym::BOX_F64, cheby_rt_box_f64 as *const u8),
        (sym::BOX_F32, cheby_rt_box_f32 as *const u8),
        (sym::FMOD_F64, cheby_rt_fmod_f64 as *const u8),
        (sym::FMOD_F32, cheby_rt_fmod_f32 as *const u8),
        (sym::CONST_MISSING, cheby_rt_const_missing as *const u8),
        (sym::UNRESOLVED, cheby_rt_unresolved as *const u8),
        (
            sym::LIST_SLICE_OWNED,
            cheby_rt_list_slice_owned as *const u8,
        ),
        (
            sym::STACK_SLOW_FRAME,
            cheby_rt_stack_slow_frame as *const u8,
        ),
        (sym::SCOPE_OPEN, cheby_rt_scope_open as *const u8),
        (sym::SCOPE_CLOSE, cheby_rt_scope_close as *const u8),
        (sym::STATIC_ERR_NIL, data(&cheby_rt_static_err_nil)),
        (
            sym::STACK_SLOW_UNWIND,
            cheby_rt_stack_slow_unwind as *const u8,
        ),
        (
            sym::STACK_SLOW_FRAME_UNWIND,
            cheby_rt_stack_slow_frame_unwind as *const u8,
        ),
        (sym::BLOCKING_CALL, cheby_rt_blocking_call as *const u8),
        (sym::RELEASE_FIELDS, cheby_rt_release_fields as *const u8),
        (sym::REUSE_HIT, cheby_rt_reuse_hit as *const u8),
        (sym::ALLOC_MISS, cheby_rt_alloc_miss as *const u8),
        (
            sym::DROP_REUSE_CHECKED,
            cheby_rt_drop_reuse_checked as *const u8,
        ),
        (
            sym::ALLOC_REUSE_CHECKED,
            cheby_rt_alloc_reuse_checked as *const u8,
        ),
        (sym::FREE_UNIQUE, cheby_rt_free_unique as *const u8),
        (sym::LIST_UNCONS, cheby_rt_list_uncons as *const u8),
        (
            sym::LIST_UNCONS_OWNED,
            cheby_rt_list_uncons_owned as *const u8,
        ),
        (sym::LIST_PREPEND, cheby_rt_list_prepend as *const u8),
        (sym::MAP_FIND, cheby_rt_map_find as *const u8),
        (sym::MAP_VALUE_AT, cheby_rt_map_value_at as *const u8),
        (sym::LIST_SET, cheby_rt_list_set as *const u8),
        (sym::ALLOC_SLOW, cheby_rt_alloc_slow as *const u8),
        (sym::ALLOC_MISS_SLOW, cheby_rt_alloc_miss_slow as *const u8),
        (
            sym::FREE_UNIQUE_SLOW,
            cheby_rt_free_unique_slow as *const u8,
        ),
        (sym::DROP_SAVING, cheby_rt_drop_saving as *const u8),
        (sym::MAP_UPSERT, cheby_rt_map_upsert as *const u8),
        (sym::MAP_SLOT_TAKE, cheby_rt_map_slot_take as *const u8),
        (
            sym::MAP_UPSERT_FOUND,
            cheby_rt_map_upsert_found as *const u8,
        ),
        (
            sym::MAP_UPSERT_STORE,
            cheby_rt_map_upsert_store as *const u8,
        ),
        (sym::MAP_WITH_VALUES, cheby_rt_map_with_values as *const u8),
        (sym::SORT_START, cheby_rt_sort_start as *const u8),
        (sym::BUFFER_STEP, cheby_rt_buffer_step as *const u8),
        (sym::BUFFER_FINISH, cheby_rt_buffer_finish as *const u8),
        (sym::HEAP_LIST_START, cheby_rt_heap_list_start as *const u8),
        (sym::HEAP_PUSH, cheby_rt_heap_push as *const u8),
        (sym::HEAP_POP, cheby_rt_heap_pop as *const u8),
        (sym::HEAP_HEAPIFY, cheby_rt_heap_heapify as *const u8),
        (sym::HEAP_STEP, cheby_rt_heap_step as *const u8),
        (sym::SPLIT_NEXT, cheby_rt_split_next as *const u8),
        (sym::SPLIT_PART, cheby_rt_split_part as *const u8),
        (sym::FN_WRAP, cheby_rt_fn_wrap as *const u8),
        (sym::FN_WRAPPED, cheby_rt_fn_wrapped as *const u8),
        (sym::STATS_COUNTING, data(crate::stats::counting_flag())),
    ]
}

/// Every runtime symbol and its address: the runtime's own symbols in the
/// order of [`sym::ALL`], then every kernel.
#[must_use]
pub fn symbols() -> Vec<(&'static str, *const u8)> {
    let mut out = runtime_symbols().to_vec();
    out.extend(desc::symbols());
    out.extend(crate::ffi::result_helpers());
    io::kernels(&mut out);
    num::kernels(&mut out);
    bigint::kernels(&mut out);
    list::kernels(&mut out);
    text::kernels(&mut out);
    bytes::kernels(&mut out);
    env::kernels(&mut out);
    hamt::kernels(&mut out);
    consteval::kernels(&mut out);
    fiber_ops::kernels(&mut out);
    random::kernels(&mut out);
    runtime_info::kernels(&mut out);
    time::kernels(&mut out);
    net::kernels(&mut out);
    file::kernels(&mut out);
    crate::http::kernels(&mut out);
    crate::process::kernels(&mut out);
    context::kernels(&mut out);
    crate::option::kernels(&mut out);
    crate::digest::kernels(&mut out);
    crate::property::kernels(&mut out);
    crate::seq::kernels(&mut out);
    crate::regex::kernels(&mut out);
    // `cheby.h`'s functions, which C code calls (D-945): runtime exports,
    // so E0055 and the C-object check reserve them (D-944, D-1204).
    crate::ffi::kernels(&mut out);
    out
}

/// The std modules whose kernels are all registered, from every kernel
/// module's `COMPLETE`.
#[must_use]
pub fn complete_modules() -> Vec<&'static str> {
    [
        io::COMPLETE,
        num::COMPLETE,
        bigint::COMPLETE,
        list::COMPLETE,
        text::COMPLETE,
        bytes::COMPLETE,
        env::COMPLETE,
        hamt::COMPLETE,
        consteval::COMPLETE,
        fiber_ops::COMPLETE,
        random::COMPLETE,
        runtime_info::COMPLETE,
        time::COMPLETE,
        net::COMPLETE,
        file::COMPLETE,
        crate::http::COMPLETE,
        crate::process::COMPLETE,
        context::COMPLETE,
        crate::option::COMPLETE,
        crate::digest::COMPLETE,
        crate::property::COMPLETE,
        crate::seq::COMPLETE,
        crate::regex::COMPLETE,
    ]
    .concat()
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::fmt::Write as _;
    use std::path::{Path, PathBuf};

    use super::*;
    use crate::abi;
    use crate::object::static_ctor;

    #[test]
    fn symbols_list_every_abi_name_in_order() {
        let names: Vec<_> = symbols().into_iter().map(|(name, _)| name).collect();
        assert_eq!(names.get(..sym::ALL.len()), Some(&sym::ALL[..]));
        for name in &names[sym::ALL.len()..] {
            assert!(
                name.starts_with("cheby_") && !name.starts_with("cheby_rt_"),
                "`{name}` is not a kernel name"
            );
        }
        let unique: BTreeSet<_> = names.iter().collect();
        assert_eq!(unique.len(), names.len(), "a symbol is registered twice");
        assert!(symbols().iter().all(|(_, address)| !address.is_null()));
        // Intrinsics get compiler-generated bodies, never a runtime
        // symbol (D-693).
        for intrinsic in sym::INTRINSICS {
            assert!(!names.contains(&intrinsic), "{intrinsic} is registered");
        }
    }

    #[test]
    fn the_static_err_nil_symbol_points_to_its_object() {
        let table = symbols();
        let address = table
            .iter()
            .find(|(name, _)| *name == sym::STATIC_ERR_NIL)
            .map(|(_, address)| *address);
        assert_eq!(address, Some(data(&cheby_rt_static_err_nil)));
    }

    #[test]
    fn static_ctor_symbols_point_to_their_objects() {
        let table = symbols();
        for id in 0..abi::layout::FIRST_USER {
            let Some(name) = sym::static_ctor(id) else {
                assert!(static_ctor(id).is_none());
                continue;
            };
            let address = table
                .iter()
                .find(|(entry, _)| *entry == name)
                .map(|(_, address)| *address);
            assert_eq!(address, static_ctor(id).map(data));
        }
    }

    /// Every `std/**/*.cheby` file, sorted.
    fn std_files(dir: &Path, out: &mut Vec<PathBuf>) {
        let mut entries: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        entries.sort();
        for path in entries {
            if path.is_dir() {
                std_files(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "cheby") {
                out.push(path);
            }
        }
    }

    /// The native symbols of every `@external(native, "…")` in `source`.
    fn native_symbols(source: &str) -> Vec<String> {
        let mut found = Vec::new();
        let mut rest = source;
        while let Some((_, after)) = rest.split_once("@external(") {
            rest = after;
            let Some(after) = after.trim_start().strip_prefix("native") else {
                continue;
            };
            let after = after.trim_start().trim_start_matches(',').trim_start();
            if let Some((symbol, _)) = after
                .strip_prefix('"')
                .and_then(|quoted| quoted.split_once('"'))
            {
                found.push(symbol.to_owned());
            }
        }
        found
    }

    /// The std module path of a file under `root`: `int`, `json::decode`.
    fn module_path(root: &Path, file: &Path) -> String {
        let relative = file.strip_prefix(root).unwrap().with_extension("");
        relative
            .components()
            .map(|part| part.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("::")
    }

    /// Plan §4.3.3: a std module listed in some `COMPLETE` must have every
    /// kernel registered, and every registered kernel must be declared in
    /// std. Prints the kernels still missing, per std module.
    #[test]
    fn registered_kernels_match_std() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../std");
        let mut files = Vec::new();
        std_files(&root, &mut files);
        assert!(!files.is_empty(), "no std sources under {}", root.display());
        let mut declared: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for file in &files {
            let source = std::fs::read_to_string(file).unwrap();
            let symbols = native_symbols(&source);
            if !symbols.is_empty() {
                declared.insert(module_path(&root, file), symbols);
            }
        }
        let registered: BTreeSet<&str> = symbols().into_iter().map(|(name, _)| name).collect();
        let complete = complete_modules();
        let mut errors = Vec::new();
        let mut report = String::new();
        for (module, symbols) in &declared {
            // Intrinsics get compiler-generated bodies and are never
            // registered (D-693).
            let missing: Vec<&str> = symbols
                .iter()
                .map(String::as_str)
                .filter(|symbol| !registered.contains(symbol) && !sym::INTRINSICS.contains(symbol))
                .collect();
            writeln!(
                report,
                "std::{module}: {} of {} kernels missing{}{}",
                missing.len(),
                symbols.len(),
                if missing.is_empty() { "" } else { ": " },
                missing.join(", ")
            )
            .unwrap();
            if complete.contains(&module.as_str()) && !missing.is_empty() {
                errors.push(format!(
                    "std::{module} is listed as complete but misses {}",
                    missing.join(", ")
                ));
            }
            // M1's exit (plan §1, item 4): every std module with kernels is
            // complete.
            if !complete.contains(&module.as_str()) {
                errors.push(format!("std::{module} is in no kernel module's COMPLETE"));
            }
        }
        for module in &complete {
            if !declared.contains_key(*module) {
                errors.push(format!("`{module}` in COMPLETE declares no kernels in std"));
            }
        }
        let all_declared: BTreeSet<&str> =
            declared.values().flatten().map(String::as_str).collect();
        for name in &registered {
            // `cheby.h`'s functions are called by C code, never declared
            // in std (D-945).
            if !name.starts_with("cheby_rt_")
                && !name.starts_with(crate::ffi::PREFIX)
                && !all_declared.contains(name)
            {
                errors.push(format!("`{name}` is registered but not declared in std"));
            }
        }
        println!("{report}");
        assert!(errors.is_empty(), "{}", errors.join("\n"));
    }

    /// The C type of a Cheby type at the kernel boundary (§12.5.1, plan
    /// §6); `()` for a missing or `Nil` result.
    fn c_type(cheby: &str) -> &'static str {
        match cheby {
            "Int" | "I64" => "i64",
            "I8" => "i8",
            "I16" => "i16",
            "I32" => "i32",
            "U8" => "u8",
            "U16" => "u16",
            "U32" => "u32",
            "U64" => "u64",
            "Bool" => "bool",
            "Float" => "f64",
            "" | "Nil" => "()",
            _ => "Word",
        }
    }

    /// The C signature of the function declared on `line` (`fn name(…) ->
    /// T` or `pub fn …`), or `None` if the line declares none.
    fn c_signature(line: &str) -> Option<(Vec<&'static str>, &'static str)> {
        let line = line.trim();
        let rest = line
            .strip_prefix("pub fn ")
            .or_else(|| line.strip_prefix("priv fn "))
            .or_else(|| line.strip_prefix("fn "))?;
        let (_, rest) = rest.split_once('(')?;
        let mut depth = 0_u32;
        let close = rest.char_indices().find_map(|(i, c)| match c {
            '(' => {
                depth = depth.saturating_add(1);
                None
            }
            ')' if depth == 0 => Some(i),
            ')' => {
                depth = depth.saturating_sub(1);
                None
            }
            _ => None,
        })?;
        let (params, result) = rest.split_at(close);
        // A local `fn` of a test block may leave its parameter types to
        // inference: it declares no kernel.
        let params = top_level_parts(params)
            .into_iter()
            .map(str::trim)
            .filter(|param| !param.is_empty())
            .map(|param| Some(c_type(param.split_once(':')?.1.trim())))
            .collect::<Option<Vec<_>>>()?;
        let result = result
            .get(1..)?
            .trim()
            .strip_prefix("->")
            .unwrap_or("")
            .trim();
        let result = result.strip_suffix('{').unwrap_or(result).trim();
        Some((params, c_type(result)))
    }

    /// `params` split at each comma outside parentheses and angle
    /// brackets, so a tuple type `(U64, String)`, a generic type
    /// `Result<A, B>` and a function type `fn(A, B) -> R` stay one
    /// parameter. The `>` of `->` closes no angle bracket.
    fn top_level_parts(params: &str) -> Vec<&str> {
        let mut parts = Vec::new();
        let mut parens = 0_u32;
        let mut angles = 0_u32;
        let mut start = 0;
        let mut previous = ' ';
        for (i, c) in params.char_indices() {
            match c {
                '(' => parens = parens.saturating_add(1),
                ')' => parens = parens.saturating_sub(1),
                '<' => angles = angles.saturating_add(1),
                '>' if previous != '-' => angles = angles.saturating_sub(1),
                ',' if parens == 0 && angles == 0 => {
                    parts.push(params.get(start..i).unwrap_or_default());
                    start = i.saturating_add(1);
                }
                _ => {}
            }
            previous = c;
        }
        parts.push(params.get(start..).unwrap_or_default());
        parts
    }

    /// Every kernel of `std::string`, `std::bytes`, `std::io` and
    /// `std::env` has the C signature of its `@external` declaration in
    /// `std/` (plan §6), after the context pointer for a `@std_context`
    /// kernel, and carries `@std_context` exactly when its native function
    /// takes that pointer (D-692): io's five suspending kernels, which run
    /// on the blocking pool (D-683), and its six writes to a standard
    /// stream, which decide in a case (D-2042), and no other. The numeric modules
    /// check theirs in `num`'s tests.
    #[test]
    fn text_bytes_io_and_env_kernels_match_their_declarations() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../std");
        let mut declared = BTreeMap::new();
        let mut declared_context = BTreeSet::new();
        for module in ["string", "bytes", "io", "env"] {
            let source = std::fs::read_to_string(root.join(format!("{module}.cheby"))).unwrap();
            for (symbol, context, signature) in kernel_declarations(&source) {
                if context {
                    declared_context.insert(symbol.clone());
                }
                // `std::io` binds `bytes::length`'s kernel again for
                // `copy` (D-1072) and `string::add`'s for `debug_as`
                // (D-1603): one symbol may be bound twice, with one C
                // signature (E0054, D-455).
                if module == "io"
                    && matches!(symbol.as_str(), "cheby_bytes_length" | "cheby_string_add")
                {
                    assert_eq!(declared.get(&symbol), Some(&signature), "{symbol}");
                    continue;
                }
                assert!(
                    declared.insert(symbol.clone(), signature).is_none(),
                    "{symbol} is declared twice"
                );
            }
        }
        let registered_context: BTreeSet<String> = io::CONTEXT_KERNELS
            .iter()
            .map(|&name| name.to_owned())
            .collect();
        assert_eq!(
            registered_context, declared_context,
            "the kernels that take the context pointer and the `@std_context` declarations differ"
        );
        assert_eq!(registered_context.len(), 11);
        let mut registered = BTreeMap::new();
        for (name, params, result) in [
            text::signatures(),
            bytes::signatures(),
            io::signatures(),
            env::signatures(),
        ]
        .into_iter()
        .flatten()
        {
            assert!(
                registered
                    .insert(name.to_owned(), (params.to_vec(), result))
                    .is_none(),
                "{name} twice"
            );
        }
        assert_eq!(registered, declared);
        assert_eq!(registered.len(), 30 + 39 + 11 + 4);
    }

    /// A kernel declaration: its native symbol, whether it is
    /// `@std_context`, and its C signature.
    type Declaration = (String, bool, (Vec<&'static str>, &'static str));

    /// The kernel declarations of `source`: each `@external(native, …)`
    /// symbol, whether `@std_context` came before it, and the C signature
    /// of the `fn` that follows, whose header may span several lines
    /// (`cheby fmt` puts each parameter of a long list on its own line). A
    /// header ends where its parentheses balance.
    fn kernel_declarations(source: &str) -> Vec<Declaration> {
        let mut out = Vec::new();
        let mut pending: Option<String> = None;
        let mut context = false;
        let mut header = String::new();
        for line in source.lines() {
            let trimmed = line.trim();
            if header.is_empty() {
                if trimmed.starts_with("@std_context") {
                    context = true;
                    continue;
                }
                if let Some(symbol) = native_symbols(line).pop() {
                    pending = Some(symbol);
                    continue;
                }
                if !["fn ", "pub fn ", "priv fn "]
                    .iter()
                    .any(|start| trimmed.starts_with(start))
                {
                    continue;
                }
            }
            header.push_str(trimmed);
            header.push(' ');
            let opened = header.matches('(').count();
            if opened == 0 || opened != header.matches(')').count() {
                continue;
            }
            if let Some(signature) = c_signature(&header) {
                if let Some(symbol) = pending.take() {
                    out.push((symbol, context, signature));
                }
                context = false;
            }
            header.clear();
        }
        out
    }

    #[test]
    fn kernel_declarations_span_lines() {
        let source = "@std_context\n@external(native, \"cheby_a\")\n@external(js, \"./a.mjs\", \"a\")\n\
                      fn a<T>(\n  x: Selector<T>,\n  seconds: Int,\n  apply: fn() -> T,\n) -> Selector<T>\n\n\
                      @external(native, \"cheby_b\")\nfn b() -> U64\n";
        assert_eq!(
            kernel_declarations(source),
            [
                (
                    "cheby_a".to_owned(),
                    true,
                    (vec!["Word", "i64", "Word"], "Word")
                ),
                ("cheby_b".to_owned(), false, (vec![], "u64")),
            ]
        );
    }

    /// Every kernel of the tier-2 modules `std::channel`, `std::fiber`,
    /// `std::selector`, `std::random` and `std::runtime` has the C signature
    /// of its `@external` declaration in `std/`, after the context pointer
    /// for a `@std_context` kernel, and carries `@std_context` exactly when
    /// its native function takes that pointer (plan §2.5 and checkpoint 3's
    /// §2.1, D-692): every kernel of `fiber_ops`, `random`'s five kernels
    /// of the seeded stream (D-1574) and `runtime`'s `thread_count` and
    /// `set_thread_count` do; `random`'s `host_bits` and `runtime`'s
    /// `cpu_count` do not. The intrinsic `scope_run` has no kernel (D-693).
    #[test]
    fn tier2_kernels_match_their_declarations() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../std");
        let mut declared = BTreeMap::new();
        let mut declared_context = BTreeSet::new();
        for module in ["channel", "fiber", "selector", "random", "runtime"] {
            let source = std::fs::read_to_string(root.join(format!("{module}.cheby"))).unwrap();
            for (symbol, context, signature) in kernel_declarations(&source) {
                if sym::INTRINSICS.contains(&symbol.as_str()) {
                    continue;
                }
                if context {
                    declared_context.insert(symbol.clone());
                }
                assert!(
                    declared.insert(symbol.clone(), signature).is_none(),
                    "{symbol} is declared twice"
                );
            }
        }
        let mut registered = BTreeMap::new();
        let mut registered_context = BTreeSet::new();
        let fiber_and_channel = fiber_ops::signatures();
        registered_context.extend(fiber_and_channel.iter().map(|kernel| kernel.0.to_owned()));
        registered_context.extend(
            runtime_info::CONTEXT_KERNELS
                .iter()
                .chain(random::CONTEXT_KERNELS.iter())
                .map(|&name| name.to_owned()),
        );
        for (name, params, result) in [
            fiber_and_channel,
            random::signatures(),
            runtime_info::signatures(),
        ]
        .into_iter()
        .flatten()
        {
            assert!(
                registered
                    .insert(name.to_owned(), (params.to_vec(), result))
                    .is_none(),
                "{name} twice"
            );
        }
        assert_eq!(registered, declared);
        assert_eq!(
            registered_context, declared_context,
            "the kernels that take the context pointer and the `@std_context` declarations differ"
        );
        // channel and fiber 16 (`fiber::cancel`'s `sys_cancel`, D-1060,
        // `fiber::interruptible`'s `sys_arm_interrupt`, D-1073, `fiber::raise`'s
        // `sys_raise`, D-1097, `fiber::yield_now`'s `sys_yield_now`, D-1102,
        // `channel`'s `sys_send_now` and `sys_receive_now`, D-1099, and
        // `sys_send_for`, D-2091, and `sys_receive_for`, D-2093),
        // selector 6 (`sys_select_now`, D-1099),
        // random 6 (`host_bits` and the seeded stream's five, D-1574),
        // runtime 3.
        assert_eq!(registered.len(), 16 + 6 + 6 + 3);
        assert_eq!(registered_context.len(), 16 + 6 + 5 + 2);
    }

    /// Every kernel of `std::net` has the C signature of its `@external`
    /// declaration in `std/net.cheby`, after the context pointer, and every
    /// one is `@std_context` (D-985, D-692): ten, the package-visible
    /// `sys_connect_tls` among them.
    #[test]
    fn net_kernels_match_their_declarations() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../std");
        let source = std::fs::read_to_string(root.join("net.cheby")).unwrap();
        let mut declared = BTreeMap::new();
        for (symbol, context, signature) in kernel_declarations(&source) {
            assert!(context, "{symbol} is not `@std_context`");
            assert!(
                declared.insert(symbol.clone(), signature).is_none(),
                "{symbol} is declared twice"
            );
        }
        let registered: BTreeMap<String, (Vec<&'static str>, &'static str)> = net::signatures()
            .into_iter()
            .map(|(name, params, result)| (name.to_owned(), (params.to_vec(), result)))
            .collect();
        assert_eq!(registered, declared);
        assert_eq!(registered.len(), 10);
    }

    /// Every kernel of `std::file` has the C signature of its `@external`
    /// declaration in `std/file.cheby`, after the context pointer for a
    /// `@std_context` kernel, and carries `@std_context` exactly when its
    /// native function takes that pointer (D-985, D-692): the fifteen that
    /// suspend do, and `sys_std_stream`, which neither waits nor fails
    /// (D-1071), does not.
    #[test]
    fn file_kernels_match_their_declarations() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../std");
        let source = std::fs::read_to_string(root.join("file.cheby")).unwrap();
        let mut declared = BTreeMap::new();
        for (symbol, context, signature) in kernel_declarations(&source) {
            assert!(
                declared
                    .insert(symbol.clone(), (signature, context))
                    .is_none(),
                "{symbol} is declared twice"
            );
        }
        let registered: BTreeMap<String, ((Vec<&'static str>, &'static str), bool)> =
            file::signatures()
                .into_iter()
                .map(|(name, params, result, context)| {
                    (name.to_owned(), ((params.to_vec(), result), context))
                })
                .collect();
        assert_eq!(registered, declared);
        assert_eq!(registered.len(), 16);
        assert_eq!(
            registered.values().filter(|(_, context)| *context).count(),
            15
        );
    }

    /// `std::process`'s kernels have the C signatures of their `@external`
    /// declarations in `std/process.cheby`, after the context pointer, and
    /// every one is `@std_context` (D-985, D-692, `process.md`): `sys_exit`,
    /// whose `Never` result is the uniform word.
    #[test]
    fn process_kernels_match_their_declarations() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../std");
        let source = std::fs::read_to_string(root.join("process.cheby")).unwrap();
        let mut declared = BTreeMap::new();
        for (symbol, context, signature) in kernel_declarations(&source) {
            if !symbol.starts_with("cheby_process_") {
                continue;
            }
            assert!(context, "{symbol} is not `@std_context`");
            assert!(
                declared.insert(symbol.clone(), signature).is_none(),
                "{symbol} is declared twice"
            );
        }
        let registered: BTreeMap<String, (Vec<&'static str>, &'static str)> =
            crate::process::signatures()
                .into_iter()
                .map(|(name, params, result)| (name.to_owned(), (params.to_vec(), result)))
                .collect();
        assert_eq!(registered, declared);
        assert!(registered.contains_key("cheby_process_sys_exit"));
    }

    /// `std::option`'s one kernel, `panic_at`, has the C signature of its
    /// `@external` declaration in `std/option.cheby` and is not
    /// `@std_context`: it finds the running fiber itself (D-1647).
    #[test]
    fn option_kernels_match_their_declarations() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../std");
        let source = std::fs::read_to_string(root.join("option.cheby")).unwrap();
        let mut declared = BTreeMap::new();
        for (symbol, context, signature) in kernel_declarations(&source) {
            assert!(!context, "{symbol} is `@std_context`");
            assert!(
                declared.insert(symbol.clone(), signature).is_none(),
                "{symbol} is declared twice"
            );
        }
        let registered: BTreeMap<String, (Vec<&'static str>, &'static str)> =
            crate::option::signatures()
                .into_iter()
                .map(|(name, params, result)| (name.to_owned(), (params.to_vec(), result)))
                .collect();
        assert_eq!(registered, declared);
        assert!(registered.contains_key("cheby_option_panic_at"));
    }

    /// `std::digest`'s kernels have the C signatures of their `@external`
    /// declarations in `std/digest.cheby` (D-2130), and only `sys_update`
    /// and `sys_finish`, which check their `Hasher`, are `@std_context`
    /// (D-2194).
    #[test]
    fn digest_kernels_match_their_declarations() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../std");
        let source = std::fs::read_to_string(root.join("digest.cheby")).unwrap();
        let mut declared = BTreeMap::new();
        for (symbol, context, signature) in kernel_declarations(&source) {
            let checks = matches!(
                symbol.as_str(),
                "cheby_digest_sys_update" | "cheby_digest_sys_finish"
            );
            assert_eq!(context, checks, "{symbol}: `@std_context` is {context}");
            assert!(
                declared.insert(symbol.clone(), signature).is_none(),
                "{symbol} is declared twice"
            );
        }
        let registered: BTreeMap<String, (Vec<&'static str>, &'static str)> =
            crate::digest::signatures()
                .into_iter()
                .map(|(name, params, result)| (name.to_owned(), (params.to_vec(), result)))
                .collect();
        assert_eq!(registered, declared);
        assert!(registered.contains_key("cheby_digest_sys_update"));
    }

    /// `std::seq`'s kernels have the C signatures of their `@external`
    /// declarations in `std/seq.cheby`, and all but `sys_replace`, which is
    /// called without a wrapper, are `@std_context` (D-2055, D-3285). The other symbols it binds are
    /// an intrinsic and kernels of `std::channel` and `std::fiber`, which it
    /// does not import.
    #[test]
    fn seq_kernels_match_their_declarations() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../std");
        let source = std::fs::read_to_string(root.join("seq.cheby")).unwrap();
        let mut declared = BTreeMap::new();
        for (symbol, context, signature) in kernel_declarations(&source) {
            if !symbol.starts_with("cheby_seq_") {
                continue;
            }
            let takes = symbol != "cheby_seq_sys_replace";
            assert_eq!(context, takes, "{symbol}: `@std_context` is {context}");
            assert!(
                declared.insert(symbol.clone(), signature).is_none(),
                "{symbol} is declared twice"
            );
        }
        let registered: BTreeMap<String, (Vec<&'static str>, &'static str)> =
            crate::seq::signatures()
                .into_iter()
                .map(|(name, params, result)| (name.to_owned(), (params.to_vec(), result)))
                .collect();
        assert_eq!(registered, declared);
        assert_eq!(registered.len(), 3);
    }

    /// `std::regex`'s kernels have the C signatures of their `@external`
    /// declarations in `std/regex.cheby` (D-3294). The other symbols it binds
    /// are conversions of the numeric modules, which it does not import.
    #[test]
    fn regex_kernels_match_their_declarations() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../std");
        let source = std::fs::read_to_string(root.join("regex.cheby")).unwrap();
        let mut declared = BTreeMap::new();
        for (symbol, context, signature) in kernel_declarations(&source) {
            if !symbol.starts_with("cheby_regex_") {
                continue;
            }
            assert!(!context, "{symbol} is `@std_context`");
            assert!(
                declared.insert(symbol.clone(), signature).is_none(),
                "{symbol} is declared twice"
            );
        }
        let registered: BTreeMap<String, (Vec<&'static str>, &'static str)> =
            crate::regex::signatures()
                .into_iter()
                .map(|(name, params, result)| (name.to_owned(), (params.to_vec(), result)))
                .collect();
        assert_eq!(registered, declared);
        assert_eq!(registered.len(), 2);
    }

    #[test]
    fn signatures_are_read_from_declarations() {
        assert_eq!(
            c_signature("fn sys_read_line() -> Result<Option<String>, (Int, String)>"),
            Some((vec![], "Word"))
        );
        assert_eq!(
            c_signature("pub fn slice(text: String, start: Int, end: Int) -> String"),
            Some((vec!["Word", "i64", "i64"], "Word"))
        );
        assert_eq!(
            c_signature("pub fn print(text: String)"),
            Some((vec!["Word"], "()"))
        );
        assert_eq!(
            c_signature("priv fn sys_local_port(listener: Listener) -> Int"),
            Some((vec!["Word"], "i64"))
        );
        assert_eq!(c_signature("pub type Error {"), None);
        // A comma inside a tuple, a generic type or a function type does
        // not end a parameter.
        assert_eq!(
            c_signature("fn sys_get<T>(identity: (U64, String, String), default: T) -> T"),
            Some((vec!["Word", "Word"], "Word"))
        );
        assert_eq!(
            c_signature("fn f(outcome: Result<Int, String>, n: Int) -> Bool"),
            Some((vec!["Word", "i64"], "bool"))
        );
        assert_eq!(
            c_signature("fn g<A, B, R>(apply: fn(A, B) -> R, n: U64) -> Map<A, B>"),
            Some((vec!["Word", "u64"], "Word"))
        );
        assert_eq!(
            c_signature("fn h(apply: fn(Result<A, B>) -> Option<R>, last: I32)"),
            Some((vec!["Word", "i32"], "()"))
        );
    }

    /// `std::context`'s kernels have the C signatures of their `@external`
    /// declarations in `std/context.cheby`, after the context pointer, and
    /// every one is `@std_context` (D-692, D-1573): `sys_get` and
    /// `sys_bind`, whose tuple-typed identity is one word, `sys_restore`,
    /// and the four of captured contexts, `sys_capture`, `sys_enter`,
    /// `sys_leave` and `sys_empty` (D-1566).
    #[test]
    fn context_kernels_match_their_declarations() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../std");
        let source = std::fs::read_to_string(root.join("context.cheby")).unwrap();
        let mut declared = BTreeMap::new();
        let mut declared_context = BTreeSet::new();
        for (symbol, context, signature) in kernel_declarations(&source) {
            if context {
                declared_context.insert(symbol.clone());
            }
            assert!(
                declared.insert(symbol.clone(), signature).is_none(),
                "{symbol} is declared twice"
            );
        }
        let registered: BTreeMap<String, (Vec<&'static str>, &'static str)> = context::signatures()
            .into_iter()
            .map(|(name, params, result)| (name.to_owned(), (params.to_vec(), result)))
            .collect();
        assert_eq!(registered, declared);
        let registered_context: BTreeSet<String> = context::CONTEXT_KERNELS
            .iter()
            .map(|&name| name.to_owned())
            .collect();
        assert_eq!(
            registered_context, declared_context,
            "the kernels that take the context pointer and the `@std_context` declarations differ"
        );
        assert_eq!(registered.len(), 7);
    }

    /// `std::property`'s kernels have the C signatures of their `@external`
    /// declarations in `std/property.cheby`, after the context pointer, and
    /// every one is `@std_context` (D-692, D-1986): the run's start and end,
    /// the session's seed, case count and name, the open case's eleven
    /// and the last case's two accessors, the mark of the case's scope
    /// (D-2039), `sys_fail`, the replay's read and the last case's record,
    /// world (D-2047), world lines (D-2029), ending (D-2049) and spans, the
    /// session's entries, verdicts and recorded cases, and the three of
    /// machines: the case's count, the fiber's number and the name of
    /// `run_parallel`'s scope (D-2198, D-2203).
    #[test]
    fn property_kernels_match_their_declarations() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../std");
        let source = std::fs::read_to_string(root.join("property.cheby")).unwrap();
        let mut declared = BTreeMap::new();
        let mut declared_context = BTreeSet::new();
        for (symbol, context, signature) in kernel_declarations(&source) {
            if context {
                declared_context.insert(symbol.clone());
            }
            assert!(
                declared.insert(symbol.clone(), signature).is_none(),
                "{symbol} is declared twice"
            );
        }
        let registered: BTreeMap<String, (Vec<&'static str>, &'static str)> =
            crate::property::signatures()
                .into_iter()
                .map(|(name, params, result)| (name.to_owned(), (params.to_vec(), result)))
                .collect();
        assert_eq!(registered, declared);
        let registered_context: BTreeSet<String> = crate::property::CONTEXT_KERNELS
            .iter()
            .map(|&name| name.to_owned())
            .collect();
        assert_eq!(
            registered_context, declared_context,
            "the kernels that take the context pointer and the `@std_context` declarations differ"
        );
        assert_eq!(registered.len(), 32);
    }

    /// Every binding of `std::heap` is an intrinsic: a heap's updates call
    /// `compare` from generated code, so no kernel is registered for one
    /// (D-693, D-1787, D-3115).
    #[test]
    fn heap_declares_only_intrinsics() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../std");
        let source = std::fs::read_to_string(root.join("heap.cheby")).unwrap();
        let declared = kernel_declarations(&source);
        assert_eq!(declared.len(), 4);
        for (symbol, _, _) in declared {
            assert!(
                sym::INTRINSICS.contains(&symbol.as_str()),
                "{symbol} is a kernel"
            );
        }
    }

    /// `std::bigint`'s kernels have the C signatures of their `@external`
    /// declarations in `std/bigint.cheby`, and none is `@std_context`
    /// (D-2111).
    #[test]
    fn bigint_kernels_match_their_declarations() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../std");
        let source = std::fs::read_to_string(root.join("bigint.cheby")).unwrap();
        let mut declared = BTreeMap::new();
        for (symbol, context, signature) in kernel_declarations(&source) {
            assert!(!context, "{symbol} is `@std_context`");
            // `std::bigint` binds `option::panic_at`'s kernel again for its
            // divisions, since it cannot import `std::option` (D-2520).
            if symbol == "cheby_option_panic_at" {
                continue;
            }
            assert!(
                declared.insert(symbol.clone(), signature).is_none(),
                "{symbol} is declared twice"
            );
        }
        let registered: BTreeMap<String, (Vec<&'static str>, &'static str)> = bigint::signatures()
            .into_iter()
            .map(|(name, params, result)| (name.to_owned(), (params.to_vec(), result)))
            .collect();
        assert_eq!(registered, declared);
        assert_eq!(registered.len(), 27);
    }

    #[test]
    fn native_symbols_are_found_in_attributes() {
        let source = "@external(native, \"cheby_a_b\")\n@external(js, \"./a.mjs\", \"b\")\n\
                      @external( native ,\"cheby_c\")";
        assert_eq!(native_symbols(source), ["cheby_a_b", "cheby_c"]);
    }
}
