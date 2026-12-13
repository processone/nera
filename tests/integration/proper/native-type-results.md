# Native PropEr type resolution: Linux verification

Reference: Erlang/OTP **27.3.4.6** (erts **15.2.7.4**), Linux x86-64.
Native compiler: locked release build with Rust **1.100.0**. Both runs use
pristine PropEr **1.5.0** (`5640d0715d4b346676267504d8e84398e2a29f75`).

## Cowlib property run

Cowlib **2.22.0** (`b92326f02df30dd62045d622a17f6ba52d96d53a`) builds all 25
modules with `TEST` defined. The runner discovers the exported `prop_`
functions and runs 100 tests per property. The BEAM build uses `+debug_info`;
the native build uses the original dependency without BEAM preparation.

| Properties | BEAM | Native before type resolution | Native with type resolution |
| --- | ---: | ---: | ---: |
| `cow_base64url` | 2/2 | 2/2 | 2/2 |
| `cow_date` | 1/1 | 1/1 | 1/1 |
| `cow_hpack` | 2/2 | 2/2 | 2/2 |
| `cow_http_hd` | 26/26 | 26/26 | 26/26 |
| `cow_iolists:prop_split_test/0` | pass | stopped | pass |
| Total | **32/32** | **31/32** | **32/32** |

Before the fix, `proper_typeserver:parse_type/1` stopped on an undefined
`erl_scan:string/1`. With type resolution, both runs printed the verdict for
`prop_split_test/0` and the driver's completion marker, and exited zero.

[Reproduction](../cowlib/README.md#all-proper-properties-from-original-sources--2026-12-08):
`native_properties.py` writes the complete commands, source hashes and
per-property verdicts to `report.json` in its work directory.

## PropEr typed-message run

The probe uses a local parameterized alias, an exported alias from another
module, a signed range, and a nonempty byte list. Both engines use the same
fixed seed and check completion after reporting every verdict.

| Property | BEAM | Native |
| --- | --- | --- |
| `prop_message_matches_declarations/0` | `true` | `true` |
| `prop_message_is_never_delivered/0` (false control) | `false` | `false` |
| `prop_macro_uses_each_argument/0` | `true` | `true` |
| `prop_macro_uses_expanded_line/0` | `true` | `true` |
| `prop_opaque_uses_constructor/0` | `true` | `true` |
| `prop_opaque_requires_constructor_spec/0` | `true` (type-body fallback) | `missing_constructor_specs` |
| `prop_opaque_requires_all_constructor_specs/0` | `false` (second constructor supplies a counterexample) | `missing_constructor_specs` |

Before the compiler read the expanded type expression, the two macro
properties disagreed with BEAM. Reading the parsed form preserves individual
arguments across `?FORALL`, `?LET` and `?LETSHRINK`, including `?LINE`.
The constructor-backed opaque property checks the revision set by `open/1`,
which is narrower than its declared representation. For the other opaque in
the same module, PropEr cannot find a usable constructor spec. The native run
returns `{error,{typeserver,{missing_constructor_specs,{proper_opaque_session,pending_session,0}}}}`
instead of accepting values generated from the type body. For the opaque with
two constructors, the native run reports the same error for `resumed_session/0`.
Without that check, dropping the constructor that takes a sized bitstring
leaves only the constructor that always satisfies the property. PropEr resolves
that constructor's return bound to `resumed_session/0`. It does not select the
accessor whose argument bound mentions `session/0` or the function-valued
return that mentions it. The complete opaque's property still passes on both
engines.

[Reproduction](README.md#erlang-types-in-native-properties):
`original_sources.py --probe native-types` writes the commands and exact
verdicts to `report.json` in its work directory.
