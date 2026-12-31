%% The part of the erlang module written in Erlang. Calls the compiler knows as
%% native built-ins are resolved first; everything here builds on them and on
%% the nera_internal primitives.
-module(erlang).
-export([phash/2, split_binary/2,
         function_exported/3, module_loaded/1, is_builtin/3,
         is_port/1, nif_error/1, nif_error/2,
         system_info/1, system_flag/2, memory/0,
         unique_integer/1,
         convert_time_unit/3, system_time/0, timestamp/0, time_offset/0, time_offset/1,
         send_after/4, read_timer/1,
         localtime/0, date/0, time/0, localtime_to_universaltime/1, universaltime_to_localtime/1,
         md5/1, pid_to_list/1, ref_to_list/1, list_to_pid/1,
         processes/0, processes_iterator/0, processes_next/1,
         delete_element/2, insert_element/3,
         fun_info/1, fun_to_list/1,
         garbage_collect/1, garbage_collect/2, yield/0, halt/2,
         binary_to_list/3, decode_packet/3]).

%% Compiled programs are linked whole, so "loaded" means linked in.
function_exported(Module, Function, Arity)
  when is_atom(Module), is_atom(Function), is_integer(Arity) ->
    nera_internal:function_exported(Module, Function, Arity);
function_exported(_, _, _) ->
    erlang:error(badarg).

module_loaded(Module) when is_atom(Module) -> nera_internal:module_loaded(Module);
module_loaded(_) -> erlang:error(badarg).

is_builtin(Module, Function, Arity)
  when is_atom(Module), is_atom(Function), is_integer(Arity),
       Arity >= -(1 bsl 59), Arity < (1 bsl 59) ->
    nera_otp_bifs:is_builtin(Module, Function, Arity);
is_builtin(_, _, _) -> erlang:error(badarg).

%% Nera has no ports: sockets and files are not port identifiers.
is_port(_) -> false.

nif_error(Reason) -> erlang:error(Reason).
nif_error(Reason, Args) -> erlang:error(Reason, Args).

%%% system_info/1 and friends

system_info(schedulers) -> nera_internal:runtime_info(schedulers);
system_info(schedulers_online) -> nera_internal:runtime_info(schedulers);
system_info(logical_processors) -> nera_internal:runtime_info(schedulers);
system_info(logical_processors_available) -> nera_internal:runtime_info(schedulers);
system_info(logical_processors_online) -> nera_internal:runtime_info(schedulers);
system_info(dirty_cpu_schedulers) -> 0;
system_info(dirty_cpu_schedulers_online) -> 0;
system_info(dirty_io_schedulers) -> 0;
system_info(process_count) -> nera_internal:runtime_info(process_count);
system_info(process_limit) -> 1048576;
system_info(atom_count) -> nera_internal:runtime_info(atom_count);
system_info(atom_limit) -> 1048576;
system_info(port_count) -> 0;
system_info(port_limit) -> 0;
system_info(otp_release) -> "29";
system_info(version) -> "17.1.2";
system_info(system_version) -> "Erlang/OTP 29 [erts-17.1.2] [nera]\n";
system_info(wordsize) -> 8;
system_info({wordsize, internal}) -> 8;
system_info({wordsize, external}) -> 8;
system_info(os_type) -> nera_internal:os_type();
system_info(os_version) -> nera_internal:os_version();
system_info(endian) -> little;
system_info(smp_support) -> true;
system_info(threads) -> true;
system_info(thread_pool_size) -> 0;
system_info(multi_scheduling) -> enabled;
system_info(kernel_poll) -> true;
system_info(heap_type) -> private;
system_info(compat_rel) -> 29;
system_info(build_type) -> opt;
system_info(time_correction) -> true;
system_info(time_warp_mode) -> no_time_warp;
system_info(Item) when is_atom(Item); is_tuple(Item) -> erlang:error(badarg);
system_info(_) -> erlang:error(badarg).

%% Flags whose effect nothing in this runtime depends on keep the value last set.
system_flag(Flag, Value) ->
    case lists:member(Flag, [backtrace_depth, fullsweep_after, min_heap_size,
                             min_bin_vheap_size, max_heap_size, scheduler_wall_time,
                             microstate_accounting, multi_scheduling, trace_control_word]) of
        true ->
            Key = {nera_system_flag, Flag},
            Old = persistent_term:get(Key, flag_default(Flag)),
            persistent_term:put(Key, Value),
            Old;
        false ->
            erlang:error(badarg)
    end.

flag_default(backtrace_depth) -> 8;
flag_default(fullsweep_after) -> 65535;
flag_default(min_heap_size) -> 233;
flag_default(min_bin_vheap_size) -> 46422;
flag_default(max_heap_size) -> #{size => 0, kill => true, error_logger => true};
flag_default(scheduler_wall_time) -> false;
flag_default(microstate_accounting) -> false;
flag_default(multi_scheduling) -> enabled;
flag_default(trace_control_word) -> 0.

memory() ->
    Processes = lists:sum([M || P <- erlang:processes(),
                                {memory, M} <- [erlang:process_info(P, memory)]]),
    Total = erlang:max(nera_internal:allocated_bytes(), Processes),
    [{total, Total}, {processes, Processes}, {processes_used, Processes},
     {system, Total - Processes}, {code, 0}].

%%% Identifiers

unique_integer(Options) when is_list(Options) ->
    check_unique_options(Options),
    erlang:unique_integer();
unique_integer(_) -> erlang:error(badarg).

check_unique_options([]) -> ok;
check_unique_options([positive | T]) -> check_unique_options(T);
check_unique_options([monotonic | T]) -> check_unique_options(T);
check_unique_options(_) -> erlang:error(badarg).

pid_to_list(Pid) -> nera_internal:pid_to_list(Pid).
ref_to_list(Ref) -> nera_internal:ref_to_list(Ref).
list_to_pid(List) -> nera_internal:list_to_pid(List).

processes() -> nera_internal:processes().
processes_iterator() -> {nera_processes, nera_internal:processes()}.
processes_next({nera_processes, []}) -> none;
processes_next({nera_processes, [Pid | Rest]}) -> {Pid, {nera_processes, Rest}};
processes_next(_) -> erlang:error(badarg).

md5(Data) -> crypto:hash(md5, Data).

%%% Time

%% Native time is the nanosecond.
convert_time_unit(Time, From, To) when is_integer(Time) ->
    FromRate = unit_rate(From),
    ToRate = unit_rate(To),
    floor_div(Time * ToRate, FromRate);
convert_time_unit(_, _, _) -> erlang:error(badarg).

floor_div(A, B) when A >= 0 -> A div B;
floor_div(A, B) -> -((-A + B - 1) div B).

unit_rate(second) -> 1;
unit_rate(millisecond) -> 1000;
unit_rate(microsecond) -> 1000000;
unit_rate(nanosecond) -> 1000000000;
unit_rate(native) -> 1000000000;
unit_rate(perf_counter) -> 1000000000;
unit_rate(seconds) -> 1;
unit_rate(milli_seconds) -> 1000;
unit_rate(micro_seconds) -> 1000000;
unit_rate(nano_seconds) -> 1000000000;
unit_rate(Hz) when is_integer(Hz), Hz > 0 -> Hz;
unit_rate(_) -> erlang:error(badarg).

system_time() -> erlang:system_time(native).
timestamp() -> os:timestamp().
time_offset() -> erlang:system_time(native) - erlang:monotonic_time(native).
time_offset(Unit) -> convert_time_unit(time_offset(), native, Unit).

send_after(Time, Dest, Msg, Options) when is_integer(Time), is_list(Options) ->
    Delay = case Options of
        [] -> Time;
        [{abs, false}] -> Time;
        [{abs, true}] -> erlang:max(0, Time - erlang:monotonic_time(millisecond));
        _ -> erlang:error(badarg)
    end,
    erlang:send_after(Delay, Dest, Msg);
send_after(_, _, _, _) -> erlang:error(badarg).

read_timer(Ref) -> nera_internal:read_timer(Ref).

%% Local time is UTC shifted by the zone offset in force at that instant.
localtime() ->
    Seconds = erlang:system_time(second),
    from_unix(Seconds + nera_internal:local_utc_offset(Seconds)).

date() -> {Date, _} = localtime(), Date.
time() -> {_, Time} = localtime(), Time.

localtime_to_universaltime({{_, _, _}, {_, _, _}} = Local) ->
    Naive = to_unix(Local),
    %% The offset at the instant itself, found from the offset at the naive guess.
    Guess = Naive - nera_internal:local_utc_offset(Naive),
    from_unix(Naive - nera_internal:local_utc_offset(Guess));
localtime_to_universaltime(_) -> erlang:error(badarg).

universaltime_to_localtime({{_, _, _}, {_, _, _}} = Universal) ->
    Seconds = to_unix(Universal),
    from_unix(Seconds + nera_internal:local_utc_offset(Seconds));
universaltime_to_localtime(_) -> erlang:error(badarg).

to_unix({{Y, M, D}, {H, Mi, S}}) ->
    Y1 = case M =< 2 of true -> Y - 1; false -> Y end,
    Era = floor_div(Y1, 400),
    Yoe = Y1 - Era * 400,
    Mp = (M + 9) rem 12,
    Doy = (153 * Mp + 2) div 5 + D - 1,
    Doe = Yoe * 365 + Yoe div 4 - Yoe div 100 + Doy,
    Days = Era * 146097 + Doe - 719468,
    Days * 86400 + H * 3600 + Mi * 60 + S.

from_unix(Seconds) ->
    Days = floor_div(Seconds, 86400),
    Rem = Seconds - Days * 86400,
    Z = Days + 719468,
    Era = floor_div(Z, 146097),
    Doe = Z - Era * 146097,
    Yoe = (Doe - Doe div 1460 + Doe div 36524 - Doe div 146096) div 365,
    Doy = Doe - (365 * Yoe + Yoe div 4 - Yoe div 100),
    Mp = (5 * Doy + 2) div 153,
    D = Doy - (153 * Mp + 2) div 5 + 1,
    M = case Mp < 10 of true -> Mp + 3; false -> Mp - 9 end,
    Y = Yoe + Era * 400 + case M =< 2 of true -> 1; false -> 0 end,
    {{Y, M, D}, {Rem div 3600, Rem rem 3600 div 60, Rem rem 60}}.

%%% Tuples and funs

delete_element(Index, Tuple) when is_integer(Index), is_tuple(Tuple),
                                  Index >= 1, Index =< tuple_size(Tuple) ->
    {Before, [_ | After]} = lists:split(Index - 1, tuple_to_list(Tuple)),
    list_to_tuple(Before ++ After);
delete_element(_, _) -> erlang:error(badarg).

insert_element(Index, Tuple, Value) when is_integer(Index), is_tuple(Tuple),
                                         Index >= 1, Index =< tuple_size(Tuple) + 1 ->
    {Before, After} = lists:split(Index - 1, tuple_to_list(Tuple)),
    list_to_tuple(Before ++ [Value | After]);
insert_element(_, _, _) -> erlang:error(badarg).

fun_info(Fun) when is_function(Fun) ->
    {module, M} = erlang:fun_info(Fun, module),
    {name, N} = erlang:fun_info(Fun, name),
    {arity, A} = erlang:fun_info(Fun, arity),
    [{module, M}, {name, N}, {arity, A}, {type, fun_type(Fun)}];
fun_info(_) -> erlang:error(badarg).

fun_type(Fun) ->
    case lists:prefix("fun ", lists:flatten(io_lib:format("~w", [Fun]))) of
        true -> external;
        false -> local
    end.

%% Local funs carry no index or uniq here, so those fields come from the name.
fun_to_list(Fun) when is_function(Fun) ->
    {module, M} = erlang:fun_info(Fun, module),
    {name, N} = erlang:fun_info(Fun, name),
    {arity, A} = erlang:fun_info(Fun, arity),
    case fun_type(Fun) of
        external -> lists:flatten(io_lib:format("fun ~w:~w/~w", [M, N, A]));
        local -> lists:flatten(io_lib:format("#Fun<~w.~w.0>", [M, erlang:phash2(N)]))
    end;
fun_to_list(_) -> erlang:error(badarg).

%%% Processes

%% A process collects its own heap; another process's heap is not reachable
%% from here, so asking for it only reports whether the process is alive.
garbage_collect(Pid) -> garbage_collect(Pid, []).

garbage_collect(Pid, Options) when is_pid(Pid), is_list(Options) ->
    Async = lists:foldl(fun({async, ReqId}, _) -> {request, ReqId};
                           ({type, T}, Acc) when T =:= major; T =:= minor -> Acc;
                           (_, _) -> erlang:error(badarg)
                        end, sync, Options),
    Done = case Pid =:= self() of
        true -> erlang:garbage_collect(), true;
        false -> erlang:is_process_alive(Pid)
    end,
    case Async of
        sync -> Done;
        {request, ReqId} -> self() ! {garbage_collect, ReqId, Done}, async
    end;
garbage_collect(_, _) -> erlang:error(badarg).

yield() -> true.

halt(Status, Options) when is_list(Options) ->
    lists:foreach(fun({flush, B}) when is_boolean(B) -> ok;
                     (_) -> erlang:error(badarg)
                  end, Options),
    erlang:halt(Status);
halt(_, _) -> erlang:error(badarg).

%%% Binaries

binary_to_list(Bin, Start, Stop)
  when is_binary(Bin), is_integer(Start), is_integer(Stop),
       Start >= 1, Stop >= Start, Stop =< byte_size(Bin) ->
    binary_to_list(binary:part(Bin, Start - 1, Stop - Start + 1));
binary_to_list(_, _, _) -> erlang:error(badarg).

decode_packet(Type, Bin, Options) -> nera_packet:decode(Type, Bin, Options).

%% A portable hash in 1..Range. The values differ from OTP's old hash, so do
%% not persist them or compare them across systems.
phash(Term, Range) when is_integer(Range), Range >= 1 ->
    erlang:phash2(Term, Range) + 1;
phash(Term, Range) -> erlang:error(badarg, [Term, Range]).

split_binary(Bin, Pos) when is_binary(Bin), is_integer(Pos), Pos >= 0,
                            Pos =< byte_size(Bin) ->
    {binary:part(Bin, 0, Pos), binary:part(Bin, Pos, byte_size(Bin) - Pos)};
split_binary(Bin, Pos) -> erlang:error(badarg, [Bin, Pos]).
