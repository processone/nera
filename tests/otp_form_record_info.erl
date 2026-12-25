%% EXPECT: otp_form_record_info_ok
%% record_info(fields, R) and record_info(size, R), in function, fun and comprehension bodies.
-module(otp_form_record_info).
-export([test/0]).

-record(point, {x, y = 0, z}).
-record(empty, {}).

fields_of() -> record_info(fields, point).

test() ->
    [x, y, z] = fields_of(),
    4 = record_info(size, point),
    [] = record_info(fields, empty),
    1 = record_info(size, empty),
    F = fun() -> {record_info(fields, point), record_info(size, point)} end,
    {[x, y, z], 4} = F(),
    Names = [N || N <- record_info(fields, point), N =/= y],
    [x, z] = Names,
    io:format("otp_form_record_info_ok~n"),
    ok.
