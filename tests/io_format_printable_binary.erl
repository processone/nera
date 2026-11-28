%% EXPECT: <<"abc">> | [<<"abc">>] | {ok,<<"abc">>} | io_format_printable_binary_ok
-module(io_format_printable_binary).
-export([test/0]).

test() ->
    Text = <<"abc">>,
    "<<\"abc\">>" = render("~p", Text),
    "[<<\"abc\">>]" = render("~p", [Text]),
    "{ok,<<\"abc\">>}" = render("~p", {ok, Text}),
    "[{ok,[<<\"abc\">>]}]" = render("~p", [{ok, [Text]}]),
    "[ok|<<\"abc\">>]" = render("~p", [ok | Text]),
    "<<\"\\\"\\\\\\n\\r\\t\\v\\b\\f\\e\">>" = render("~p", <<$", $\\, 10, 13, 9, 11, 8, 12, 27>>),
    [$<, $<, $", 160, 233, 255, $", $>, $>] = render("~p", <<160, 233, 255>>),
    "<<>>" = render("~p", <<>>),
    "<<97,98,99,0>>" = render("~p", <<"abc", 0>>),
    "<<127>>" = render("~p", <<127>>),
    "<<97,98,99,5:3>>" = render("~p", <<"abc", 5:3>>),
    "{ok,<<97,98,99>>}" = render("~w", {ok, Text}),
    "{ok,<<97,98,99>>}" = render("~lp", {ok, Text}),
    Payload = binary:copy(Text, 24),
    QuotedPayload = "<<\"" ++ binary_to_list(Payload) ++ "\">>",
    QuotedPayload = render("~p", Payload),
    QuotedPayload = render("~p", binary:part(<<0, Payload/binary, 0>>, 1, byte_size(Payload))),
    io:format("~p | ~p | ~p | io_format_printable_binary_ok~n", [Text, [Text], {ok, Text}]).

render(Format, Term) -> lists:flatten(io_lib:format(Format, [Term])).
