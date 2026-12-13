//! Native entry points for the PropEr 1.5 type server. Keep its conversion,
//! cache, generators and shrinkers; replace only the inputs from BEAM.

use nera_syntax::{
    ast::{AtomId, Module},
    parser::Parser,
};
use sha2::{Digest, Sha256};
use string_interner::{DefaultStringInterner, DefaultSymbol, Symbol};

pub(crate) const TYPE_SERVER: &str = "proper_typeserver";
pub(crate) const TYPE_FORMS: &str = "$nera_type_forms";

pub(crate) fn supports_type_server(source: &str) -> bool {
    // These private functions are not a PropEr API. Match the 1.5.0 source
    // (also on CRLF checkouts) before emitting forms that need the adapter.
    let digest = Sha256::digest(source.replace("\r\n", "\n"));
    format!("{digest:x}") == "5b2db8bbb68844d9783dccd55a88a619e0abf64e18706566e177b2c3eba94f1e"
}

pub(crate) fn adapt_type_server(
    module: &mut Module,
    atoms: &mut DefaultStringInterner,
) -> Result<(), String> {
    let source = format!(
        r#"-module(proper_typeserver).
parse_type({{'$nera_type_form', Form}}) -> {{ok, Form}};
parse_type({{'$nera_unparsed_type', _}}) -> {{error, unsupported_native_type_syntax}};
parse_type(_) -> {{error, native_type_requires_compilation}}.

get_code_and_exports(Mod) ->
    try Mod:module_info('{TYPE_FORMS}') of
        Forms -> {{ok, add_iolist(Forms), sets:from_list(Mod:module_info(exports))}}
    catch
        error:undef -> {{error, cant_find_object_file}};
        error:badarg -> {{error, no_native_type_metadata}}
    end.

eval_int({{integer, _, N}}) when is_integer(N) -> {{ok, N}};
eval_int({{op, _, '-', {{integer, _, N}}}}) when is_integer(N) -> {{ok, -N}};
eval_int(_) -> error.

expr_error(Reason, Expr) -> {{error, {{Reason, Expr}}}}.
expr_error(Reason, A, B) -> {{error, {{Reason, A, B}}}}.

add_adt(Mod, {{Name, Arity}} = Opaque, Info, Specs) ->
    Result = '$nera_original_add_adt'(Mod, Opaque, Info, Specs),
    Types = Result#mod_info.mod_types,
    Key = {{type, Name, Arity}},
    {{abs_type, _, Vars, Symbolic}} = dict:fetch(Key, Types),
    Ref = {{Mod, Name, Arity}},
    Missing = lists:any(fun
        ({{Fun, Domain, {{type, _, '$nera_incomplete_constructor', [Range]}}}}) ->
            case get_symb_call(Ref, {{Fun, Domain, Range}}) of
                {{ok, Call, RangeVars}} -> fix_vars(Ref, Call, RangeVars, Vars) =/= error;
                error -> false
            end;
        ({{_, _, {{'$nera_unparsed_constructor', Candidates}}}}) ->
            lists:member(Opaque, Candidates);
        (_) -> false
    end, Specs),
    case Missing orelse Symbolic =:= not_symb of
        true ->
            Repr = {{abs_type, {{'$nera_missing_constructor', Ref}}, Vars, not_symb}},
            Result#mod_info{{mod_types = dict:store(Key, Repr, Types)}};
        false -> Result
    end.

convert(_, {{'$nera_missing_constructor', Ref}}, _, _, _) ->
    {{error, {{missing_constructor_specs, Ref}}}}.
"#,
    );
    let mut parser = Parser::with_interner(&source, std::mem::take(atoms));
    let replacement = parser.parse_module();
    *atoms = parser.into_interner();
    if replacement.has_errors() {
        return Err("could not parse native PropEr type server adapter".into());
    }
    let saved_add_adt = AtomId(atoms.get_or_intern("$nera_original_add_adt").to_usize() as u32);
    for mut function in replacement.module.functions {
        let name = DefaultSymbol::try_from_usize(function.name.0 as usize)
            .and_then(|id| atoms.resolve(id));
        let original = module
            .functions
            .iter_mut()
            .find(|f| f.name == function.name && f.arity == function.arity)
            .ok_or("the PropEr type server does not match the native adapter")?;
        function.span = original.span;
        function.name_span = original.name_span;
        match (name, function.arity) {
            (Some("add_adt"), 4) => {
                // Keep PropEr's constructor selection, but reject raw or
                // known-incomplete constructor sets.
                original.name = saved_add_adt;
                module.functions.push(function);
            }
            (Some("convert"), 5) => {
                original.clauses.splice(..0, function.clauses);
            }
            _ => *original = function,
        }
    }
    Ok(())
}
