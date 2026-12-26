%% SCRATCH_CWD
%% EXPECT: file_consult_ok
%% file:consult/1 and file:script/1 read the .config, .app and fixture files
%% that Ranch, Cowboy and the test libraries load. Each expectation is also
%% asserted on BEAM: this module runs unchanged under erlc and erl.
-module(file_consult).
-export([test/0]).

test() ->
    Text = <<"%% leading comment\n"
             "{port, 8080}.\n"
             "[a, 'B c', \"str\", 1.5, -3, $a, 16#ff, 1_000].  % trailing\n"
             "{nested, [{k, <<\"bin\">>}, #{a => 1, \"b\" => [x | y]}]}.\n"
             "<<1,2,3>>.\n"
             "\"esc\\n\\t\\\"q\\\"\".\n"
             "'quoted atom'.\n"
             "{}. [].\n">>,
    ok = file:write_file("fc.config", Text),
    {ok, Terms} = file:consult("fc.config"),
    [{port, 8080},
     [a, 'B c', "str", 1.5, -3, 97, 255, 1000],
     {nested, [{k, <<"bin">>}, #{a := 1, "b" := [x | y]}]},
     <<1, 2, 3>>,
     "esc\n\t\"q\"",
     'quoted atom',
     {},
     []] = Terms,
    {ok, []} = file:script("fc.config"),
    {error, enoent} = file:consult("fc_missing.config"),
    ok = file:write_file("fc_bad.config", <<"{a, b.\n">>),
    {error, {1, erl_parse, _}} = file:consult("fc_bad.config"),
    ok = file:write_file("fc_var.config", <<"{a, B}.\n">>),
    {error, {1, erl_parse, _}} = file:consult("fc_var.config"),
    ok = file:write_file("fc_nodot.config", <<"{a, b}\n">>),
    {error, {_, erl_parse, _}} = file:consult("fc_nodot.config"),
    ok = file:write_file("fc_empty.config", <<"  % nothing\n">>),
    {ok, []} = file:consult("fc_empty.config"),
    ok = file:write_file("fc_lit.config", <<"[36#zz, 2#101, \"é\", $é, 'é'].\n"/utf8>>),
    {ok, [[1295, 5, [233], 233, 'é']]} = file:consult("fc_lit.config"),
    io:format("file_consult_ok~n"),
    ok.
