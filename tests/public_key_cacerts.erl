%% EXPECT: ok
%% Intent: public_key:cacerts_get/0 returns the operating system's trust store
%% as decoded certificates. The store is pointed at the Mozilla bundle through
%% the public_key cacerts_path application value, which OTP reads too, so the
%% module runs unchanged on BEAM. On macOS the keychain export runs a program
%% named by security_program in the Nera runtime; a stand-in script replaces
%% /usr/bin/security there so no real keychain is read.
-module(public_key_cacerts).
-export([test/0]).

test() ->
    ok = from_bundle_file(),
    ok = darwin_keychain_export(),
    io:format("ok~n").

from_bundle_file() ->
    application:set_env(public_key, cacerts_path, "tests/public_key_fixtures/mozilla_cacert.pem"),
    Certs = public_key:cacerts_get(),
    113 = length(Certs),
    lists:foreach(fun({cert, Der, Otp}) ->
                          true = is_binary(Der),
                          Der = public_key:pkix_encode('OTPCertificate', Otp, otp)
                  end, Certs),
    _ = public_key:cacerts_clear(),
    application:unset_env(public_key, cacerts_path),
    ok.

darwin_keychain_export() ->
    case {os:type(), nera_runtime()} of
        {{unix, darwin}, true} ->
            Script = "tests/public_key_stand_in_" ++ os:getpid() ++ ".sh",
            ok = file:write_file(Script, "#!/bin/sh\ncat tests/public_key_fixtures/mozilla_cacert.pem\n"),
            ok = file:change_mode(Script, 8#755),
            application:set_env(public_key, security_program, filename:absname(Script)),
            try
                ok = public_key:cacerts_load(),
                %% The system-roots and the System keychain each print the bundle.
                226 = length(public_key:cacerts_get())
            after
                _ = public_key:cacerts_clear(),
                application:unset_env(public_key, security_program),
                file:delete(Script)
            end,
            ok;
        _ ->
            ok
    end.

%% BEAM has no pubkey_os_cacerts:nera_native/2; running a program that only
%% exits non-zero tells the two runtimes apart without reading a keychain.
nera_runtime() ->
    try pubkey_os_cacerts:nera_native(security_export, [<<"/usr/bin/false">>, <<"none">>]) of
        {error, _} -> true;
        _ -> false
    catch
        error:undef -> false
    end.
