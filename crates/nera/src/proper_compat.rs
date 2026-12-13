//! Native entry points for the PropEr 1.5 type server. Keep its conversion,
//! cache, generators and shrinkers; replace only the inputs from BEAM.

use nera_syntax::{ast::Module, parser::Parser};
use string_interner::DefaultStringInterner;

pub(crate) const TYPE_SERVER: &str = "proper_typeserver";
pub(crate) const TYPE_FORMS: &str = "$nera_type_forms";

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
"#,
    );
    let mut parser = Parser::with_interner(&source, std::mem::take(atoms));
    let replacement = parser.parse_module();
    *atoms = parser.into_interner();
    if replacement.has_errors() {
        return Err("could not parse native PropEr type server adapter".into());
    }
    for mut function in replacement.module.functions {
        let original = module
            .functions
            .iter_mut()
            .find(|f| f.name == function.name && f.arity == function.arity)
            .ok_or("the PropEr type server does not match the native adapter")?;
        function.span = original.span;
        function.name_span = original.name_span;
        *original = function;
    }
    Ok(())
}
