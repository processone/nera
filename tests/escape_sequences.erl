%% EXPECT: escape_sequences_ok
%% Strings, quoted atoms, character literals and binaries read the
%% hexadecimal (\x41, \x{41}), control (\^A), delete (\d) and unknown (\q)
%% escapes as OTP's scanner does: in expressions, patterns, guards, binary
%% segments, adjacent strings and the names of called functions and fun
%% references. Run this same fixture on native Nera and BEAM.
-module(escape_sequences).
-export([test/0, 'Abc'/0]).

test() ->
    strings(),
    atoms(),
    chars(),
    binaries(),
    patterns(),
    calls(),
    io:format("escape_sequences_ok~n"),
    ok.

strings() ->
    [65, 98, 99] = "\x41bc",
    "Abc" = "\x{41}bc",
    "A" = "\x{0000000041}",
    [945] = "\x{3b1}",
    [16#10FFFF] = "\x{10FFFF}",
    [255] = "\xff",
    "A4" = "\x414",
    [1, 1, 0, 127, 27, 31, 26, 28] = "\^A\^a\^@\^?\^[\^_\^z\^\",
    [127] = "\d",
    "qX$ é8" = "\q\X\$\ \é\8",
    "a\nb" = "a\
b",
    "AbC" = "\x41" "\x{62}" "\103",
    6 = length(id("\x41\x{42}\^C\d\q\101")),
    ok.

atoms() ->
    'Abc' = '\x41bc',
    'Abc' = '\x{41}bc',
    'Abc' = id(list_to_atom("Abc")),
    "Abc" = atom_to_list(id('\x41bc')),
    [1] = atom_to_list(id('\^A')),
    '\001' = '\^A',
    [127] = atom_to_list(id('\d')),
    q = '\q',
    [945] = atom_to_list(id('\x{3b1}')),
    "'\\001'" = lists:flatten(io_lib:format("~w", [id('\^A')])),
    ok.

chars() ->
    65 = $\x41,
    65 = $\x{41},
    945 = $\x{3b1},
    [1, 1, 0, 127, 28] = [$\^A, $\^a, $\^@, $\^?, $\^\],
    127 = $\d,
    113 = $\q,
    66 = $\x41 + 1,
    ok.

binaries() ->
    <<0, 127>> = <<"\x00\x7f">>,
    <<1, 127, 65>> = <<"\^A\d\x41">>,
    <<"Abc">> = <<"\x41bc">>,
    3 = byte_size(id(<<"\x{41}bc">>)),
    <<206, 177>> = <<"\x{3b1}"/utf8>>,
    <<65, 66, 127>> = <<$\x41, $\x{42}, $\d>>,
    <<"bc">> = binary_tail(id(<<"Abc">>)),
    ok.

patterns() ->
    hex = classify(id("Abc")),
    control = classify(id([1])),
    delete = classify(id([127])),
    other = classify(id("\\x41bc")),
    "rest" = after_a(id("Arest")),
    atom_hex = classify_atom(id('Abc')),
    atom_control = classify_atom(id(list_to_atom([1]))),
    other = classify_atom(id('\\x41bc')),
    delete = classify_char(id(127)),
    control = classify_char(id(1)),
    other = classify_char(id($d)),
    ok.

calls() ->
    abc = '\x41bc'(),
    abc = ?MODULE:'\x{41}bc'(),
    F = fun ?MODULE:'\x41bc'/0,
    abc = F(),
    G = fun '\x41bc'/0,
    abc = G(),
    abc = apply(?MODULE, id('\x41bc'), []),
    ok.

'\x41bc'() -> abc.

classify("\x41bc") -> hex;
classify("\^A") -> control;
classify("\d") -> delete;
classify(_) -> other.

after_a("\x{41}" ++ Rest) -> Rest.

classify_atom('\x41bc') -> atom_hex;
classify_atom(A) when A =:= '\^A' -> atom_control;
classify_atom(_) -> other.

classify_char(C) when C =:= $\d -> delete;
classify_char($\^A) -> control;
classify_char(_) -> other.

binary_tail(<<"\x41", Rest/binary>>) -> Rest.

id(X) -> X.
