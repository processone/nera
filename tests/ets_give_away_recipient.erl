%% EXPECT: ets_give_away_recipient_ok
%% OTP 29 refuses self, exited and non-local recipients without transferring ownership.
-module(ets_give_away_recipient).
-export([test/0, test/1]).

test() -> test(native).

test(Engine) ->
    Self = self(),
    Tab = ets:new(transfer_check, [private]),
    ToSelf = refused(Tab, Self),
    SelfMail = receive
            {'ETS-TRANSFER', Tab, Self, cache} -> transfer
        after
            0 -> empty
        end,
    ToName = refused(Tab, transfer_worker),
    Exited = exited_recipient(),
    Nonlocal = nonlocal_recipients(Engine),
    Rejected = {badarg, true},
    {Rejected, empty, Rejected, {Rejected, reusable}, [Rejected, Rejected]} =
        {ToSelf, SelfMail, ToName, Exited, Nonlocal},
    true = ets:delete(Tab),
    io:format("ets_give_away_recipient_ok~n"),
    ok.

refused(Tab, Recipient) ->
    Result = try
            ets:give_away(Tab, Recipient, cache)
        catch
            error:badarg -> badarg
        end,
    {Result, ets:info(Tab, owner) =:= self()}.

exited_recipient() ->
    {Exited, ExitMon} = spawn_monitor(fun () -> ok
            end),
    receive
        {'DOWN', ExitMon, process, Exited, normal} -> ok
    end,
    Parent = self(),
    {Owner, OwnerMon} = spawn_monitor(fun () ->
                Tab = ets:new(transfer_cache, [named_table, private]),
                Parent ! {rejected, self(), refused(Tab, Exited)}
            end),
    Result = receive
            {rejected, Owner, Check} -> Check
        end,
    receive
        {'DOWN', OwnerMon, process, Owner, normal} -> ok
    end,
    Name = try
            ets:new(transfer_cache, [named_table, private])
        of
            transfer_cache ->
                true = ets:delete(transfer_cache),
                reusable
        catch
            error:badarg -> still_reserved
        end,
    {Result, Name}.

nonlocal_recipients(Engine) ->
    {Local, Mon} = spawn_monitor(fun () ->
                receive
                    stop -> ok
                end
            end),
    %% Retain the live local PID's number but change its node or incarnation.
    <<131, 88, 119, Len, Node:Len/binary, Number:8/binary, Creation:32>> = term_to_binary(Local),
    OtherNode = <<"worker@localhost">>,
    Foreign = <<131, 88, 119, (byte_size(OtherNode)), OtherNode/binary, Number/binary, Creation:32>>,
    OtherCreation = <<131, 88, 119, Len, Node/binary, Number/binary, (Creation bxor 1):32>>,
    Checks =
        [nonlocal_recipient(Engine, Local, ExpectedNode, Encoded) ||
            {ExpectedNode, Encoded} <- [{worker@localhost, Foreign}, {node(), OtherCreation}]],
    Local ! stop,
    receive
        {'DOWN', Mon, process, Local, normal} -> ok
    end,
    Checks.

nonlocal_recipient(Engine, Local, ExpectedNode, Encoded) ->
    Tab = ets:new(transfer_nonlocal, [private]),
    try
        binary_to_term(Encoded)
    of
        Pid when Engine =:= beam ->
            ExpectedNode = node(Pid),
            true = Pid =/= Local,
            refused(Tab, Pid);
        Pid -> {decoded_as_pid, refused(Tab, Pid)}
    catch
        error:badarg when Engine =:= native -> {badarg, ets:info(Tab, owner) =:= self()}
    end.
