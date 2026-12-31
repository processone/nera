-module(io_scan_erl_exprs_compat).
-export([test/0]).

test() ->
    {error, arguments} = io:scan_erl_exprs(nonexistent_device, "", 1),
    {ok, InvalidDevice} = file:open("tests/scan_fixtures/expressions.txt", [read]),
    {error, tokens} = io:scan_erl_exprs(InvalidDevice, "", bad_location),
    _ = file:close(InvalidDevice),
    {ok, Device} = file:open("tests/scan_fixtures/expressions.txt", [read]),
    {ok, [{atom,7,alpha},{'(',7},{integer,7,42},{',',7},
          {string,7,"hello"},{')',7},{dot,7}], 8} = io:scan_erl_exprs(Device, "", 7),
    {ok, [{var,8,'X'},{'=',8},{integer,8,1},{'+',8},{integer,8,2},{dot,8}], 9} =
        io:scan_erl_exprs(Device, "", 8),
    {eof, 9} = io:scan_erl_exprs(Device, "", 9),
    ok = file:close(Device),
    {ok, Extended} = file:open("tests/scan_fixtures/expressions_extended.txt", [read]),
    {ok, [{atom,{4,1},'hello world'}, {'(',{4,14}}, {'#',{4,15}},
          {'{',{4,16}}, {atom,{4,17},value}, {'=>',{4,23}}, {char,{4,26},46},
          {',',{4,28}}, {atom,{4,30},text}, {'=>',{4,35}},
          {string,{4,38},"x. y"}, {'}',{4,44}}, {')',{4,45}}, {dot,{4,46}}], {4,47}} =
        io:scan_erl_exprs(Extended, "", {3,5}),
    {ok, [{var,{5,1},'X'}, {'=',{5,3}}, {integer,{5,5},255},
          {'/',{5,11}}, {integer,{5,13},2}, {dot,{5,14}}], {6,1}} =
        io:scan_erl_exprs(Extended, "", {4,47}),
    {eof, {6,1}} = io:scan_erl_exprs(Extended, "", {6,1}),
    ok = file:close(Extended),
    {ok, InvalidFloat} = file:open("tests/scan_fixtures/invalid_float.txt", [read]),
    {error, {1, erl_scan, {illegal, float}}, 1} = io:scan_erl_exprs(InvalidFloat, "", 1),
    ok = file:close(InvalidFloat),
    {ok, LargeLocation} = file:open("tests/scan_fixtures/expressions.txt", [read]),
    Line = 1152921504606846975,
    LargeFirst = io:scan_erl_exprs(LargeLocation, "", Line),
    {ok, [{atom,Line,alpha},{'(',Line},{integer,Line,42},{',',Line},
          {string,Line,"hello"},{')',Line},{dot,Line}], 1152921504606846976} = LargeFirst,
    {ok, [{var,1152921504606846976,'X'} | _], 1152921504606846977} =
        io:scan_erl_exprs(LargeLocation, "", 1152921504606846976),
    ok = file:close(LargeLocation),
    ok.
