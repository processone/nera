-module(preproc_predefined).
-export([test/0]).

-define(LOG_PREFIX, ?MODULE_STRING ": ").
-define(INVOKE(Name), ?Name).

test() ->
    preproc_predefined = ?MODULE,
    true = is_integer(?LINE),
    true = ?LINE > 0,
    module_string(),
    ok.

%% ?MODULE_STRING is the module name as a string, as epp defines it.
module_string() ->
    "preproc_predefined" = ?MODULE_STRING,
    "preproc_predefined: started" = ?LOG_PREFIX "started",
    "preproc_predefined" = ?INVOKE(MODULE_STRING),
    <<"preproc_predefined">> = <<?MODULE_STRING>>,
    true = is_module_string("preproc_predefined"),
    false = is_module_string("MODULE_STRIN"),
    ok.

is_module_string(?MODULE_STRING) -> true;
is_module_string(_) -> false.
