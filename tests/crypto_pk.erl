%% EXPECT: ok
%% generate_key, compute_key, sign and verify. Vectors: RFC 7748 section 6.1,
%% RFC 8032 section 7.1, a NIST CAVS ECC CDH pair, RFC 6979 appendix A.2.5.
%% The interop section checks keys and signatures an OpenSSL-backed BEAM made
%% (RSA PKCS#1 v1.5 and PSS, ECDSA on P-256, P-384 and P-521, Ed25519).
%% Runs unchanged on BEAM.
-module(crypto_pk).
-export([test/0]).

h(Hex) -> << <<(list_to_integer([A, B], 16))>> || <<A, B>> <= list_to_binary(Hex) >>.

test() ->
    ok = x25519(),
    ok = ed25519(),
    ok = ecdh_p256(),
    ok = ecdsa_p256(),
    ok = errors(),
    ok = roundtrips(),
    ok = interop(),
        io:format("ok~n").

x25519() ->
    Alice = h("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a"),
    AlicePub = h("8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a"),
    BobPub = h("de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f"),
    Shared = h("4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742"),
    {AlicePub, Alice} = crypto:generate_key(eddh, x25519, Alice),
    Shared = crypto:compute_key(eddh, BobPub, Alice, x25519),
    {Pub, Priv} = crypto:generate_key(eddh, x25519),
    32 = byte_size(Pub), 32 = byte_size(Priv),
    ok.

ed25519() ->
    lists:foreach(fun({Seed, Pub, Msg, Sig}) ->
        {Pub, Seed} = crypto:generate_key(eddsa, ed25519, Seed),
        Sig = crypto:sign(eddsa, none, Msg, [Seed, ed25519]),
        true = crypto:verify(eddsa, none, Msg, Sig, [Pub, ed25519]),
        false = crypto:verify(eddsa, none, <<Msg/binary, 1>>, Sig, [Pub, ed25519]),
        false = crypto:verify(eddsa, none, Msg, <<0>>, [Pub, ed25519])
    end, [{h("9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60"),
           h("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"), <<>>,
           h("e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b")},
          {h("4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb"),
           h("3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c"), h("72"),
           h("92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00")}]),
    {P, S} = crypto:generate_key(eddsa, ed25519),
    Sig = crypto:sign(eddsa, none, <<"m">>, [S, ed25519]),
    true = crypto:verify(eddsa, none, <<"m">>, Sig, [P, ed25519]),
    ok.

ecdh_p256() ->
    D = h("7d7dc5f71eb29ddaf80d6214632eeae03d9058af1fb6d22ed80badb62bc1a534"),
    Peer = h("04700c48f77f56584c5cc632ca65640db91b6bacce3a4df6b42ce7cc838833d287db71e509e3fd9b060ddb20ba5c51dcc5948d46fbf640dfe0441782cab85fa4ac"),
    Z = h("46fc62106420ff012e54a434fbdd2d25ccc5852060561e68040dd7778997bd7b"),
    Pub = h("04ead218590119e8876b29146ff89ca61770c4edbbf97d38ce385ed281d8a6b23028af61281fd35e2fa7002523acc85a429cb06ee6648325389f59edfce1405141"),
    {Pub, D} = crypto:generate_key(ecdh, secp256r1, D),
    Z = crypto:compute_key(ecdh, Peer, D, secp256r1),
    lists:foreach(fun(Curve) ->
        {PA, SA} = crypto:generate_key(ecdh, Curve),
        {PB, SB} = crypto:generate_key(ecdh, Curve),
        Same = crypto:compute_key(ecdh, PB, SA, Curve),
        Same = crypto:compute_key(ecdh, PA, SB, Curve)
    end, [secp256r1, secp384r1, secp521r1]),
    ok.

%% DER SEQUENCE of two INTEGERs, for RFC 6979's (r, s).
der_sig(R, S) ->
    Int = fun(Hex) ->
        B = h(Hex),
        B1 = case B of <<1:1, _/bitstring>> -> <<0, B/binary>>; _ -> B end,
        <<2, (byte_size(B1)), B1/binary>>
    end,
    Body = <<(Int(R))/binary, (Int(S))/binary>>,
    <<16#30, (byte_size(Body)), Body/binary>>.

ecdsa_p256() ->
    Priv = h("c9afa9d845ba75166b5c215767b1d6934e50c3db36e89b127b8a622b120f6721"),
    Pub = h("0460fed4ba255a9d31c961eb74c6356d68c049b8923b61fa6ce669622e60f29fb67903fe1008b8bc99a41ae9e95628bc64f2f1b20c2d7e9f5177a3c294d4462299"),
    Sig = der_sig("efd48b2aacb6a8fd1140dd9cd45e81d69d2c877b56aaf991c34d0ea84eaf3716",
                  "f7cb1c942d657c41d436c7a1b6e29f65f3e900dbb9aff4064dc4ab2f843acda8"),
    true = crypto:verify(ecdsa, sha256, <<"sample">>, Sig, [Pub, secp256r1]),
    false = crypto:verify(ecdsa, sha256, <<"Sample">>, Sig, [Pub, secp256r1]),
    Mine = crypto:sign(ecdsa, sha256, <<"sample">>, [Priv, secp256r1]),
    true = crypto:verify(ecdsa, sha256, <<"sample">>, Mine, [Pub, secp256r1]),
    ok.

errors() ->
    {badarg, {_, _}, "Couldn't get Curve definition"} =
        catch_error(fun() -> crypto:generate_key(ecdh, foo) end),
    {error, {_, _}, "Can't do fromdata"} =
        catch_error(fun() -> crypto:compute_key(ecdh, <<1, 2>>, <<1:256>>, secp256r1) end),
    {badarg, {_, _}, "Couldn't get ECDSA public key"} =
        catch_error(fun() -> crypto:verify(ecdsa, sha256, <<"m">>, <<0>>, [<<1>>, secp256r1]) end),
    {badarg, {_, _}, "Bad digest type"} =
        catch_error(fun() -> crypto:sign(ecdsa, foo, <<"m">>, [<<1:256>>, secp256r1]) end),
    ok.

roundtrips() ->
    lists:foreach(fun({Curve, Digest}) ->
        {Pub, Priv} = crypto:generate_key(ecdh, Curve),
        Sig = crypto:sign(ecdsa, Digest, [<<"io">>, "data"], [Priv, Curve]),
        true = crypto:verify(ecdsa, Digest, <<"iodata">>, Sig, [Pub, Curve]),
        false = crypto:verify(ecdsa, Digest, <<"other">>, Sig, [Pub, Curve])
    end, [{secp256r1, sha256}, {secp384r1, sha384}, {secp521r1, sha512}]),
    {RPub, RPriv} = crypto:generate_key(rsa, {2048, 65537}),
    [<<1, 0, 1>>, N] = RPub,
    256 = byte_size(N),
    8 = length(RPriv),
    lists:foreach(fun({Digest, Opts}) ->
        Sig = crypto:sign(rsa, Digest, <<"m">>, RPriv, Opts),
        256 = byte_size(Sig),
        true = crypto:verify(rsa, Digest, <<"m">>, Sig, RPub, Opts),
        false = crypto:verify(rsa, Digest, <<"x">>, Sig, RPub, Opts)
    end, [{sha256, []}, {sha512, []},
          {sha256, [{rsa_padding, rsa_pkcs1_pss_padding}, {rsa_pss_saltlen, -1}]}]),
    ok.

interop() ->
    Msg = <<"nera interop">>,
    RSig1 = rsa_pkcs1_sha256(),
    true = crypto:verify(rsa, sha256, Msg, RSig1, rsa_pub()),
    RSig1 = crypto:sign(rsa, sha256, Msg, rsa_key()),
    true = crypto:verify(rsa, sha384, Msg, rsa_pss_sha384(), rsa_pub(),
                         [{rsa_padding, rsa_pkcs1_pss_padding}, {rsa_pss_saltlen, -1}]),
    false = crypto:verify(rsa, sha384, <<"other">>, rsa_pss_sha384(), rsa_pub(),
                          [{rsa_padding, rsa_pkcs1_pss_padding}, {rsa_pss_saltlen, -1}]),
    lists:foreach(fun(Curve) ->
        {Pub, Priv, Digest, Sig} = ec(Curve),
        true = crypto:verify(ecdsa, Digest, Msg, Sig, [Pub, Curve]),
        {Pub, Priv} = crypto:generate_key(ecdh, Curve, Priv)
    end, [secp256r1, secp384r1, secp521r1]),
    {EPub, ESeed, ESig} = ed(),
    ESig = crypto:sign(eddsa, none, Msg, [ESeed, ed25519]),
    true = crypto:verify(eddsa, none, Msg, ESig, [EPub, ed25519]),
    {Key, IV, Pt, Ctr, Cbc, Ecb} = stream(),
    Ctr = crypto:crypto_one_time(aes_256_ctr, Key, IV, Pt, true),
    Cbc = crypto:crypto_one_time(aes_256_cbc, Key, IV, binary:part(Pt, 0, 96), true),
    Ecb = crypto:crypto_one_time(aes_256_ecb, Key, binary:part(Pt, 0, 96), true),
    ok.

catch_error(F) ->
    try F() of V -> {unexpected, V}
    catch error:R -> R
    end.

%% Made once on OTP's OpenSSL-backed crypto.
rsa_key() -> [h("010001"), h("ade0d12176f49e8fc4c4a8d0182cf02ea2ee76c61bca35a2fc831597ce4db8b004d133005302bfed2b190264b6aee98a2054ab0922fc277c4cb2c52773f451f071b9072db423b181a4f8011a5694ae6a4eb4d89e29a26f3d83935fc588f9368d86f0587d36ecc214aa4d81621351861197b71813c93a72069b39ebe43d4987fc78aaecca803af30508825d90f9c117110550bbab84adca39664b3115a43261a29547cd6dfb4fcfb915df6cd71fcfc031fbf3769372351b27f63c2f6cbe5fc8f128420532e5744332ea853f697df50f1dfd5eb1e7219da47a8baa37752e604f97eba4cac9e22e7e40ef450062460dc59441a62eda0098d75d0900d7cc83b07ff3"), h("1cd9f989967df7937e806d4c7e3e72aa2261f436622516ea51010543b7b940c480402038d50d574068ced10d5a1cc2e6a6ffb593a208fa1a4f75b86e17f8f9e1ae5517e2570a37297e70a26a36e49bde4aea0a29905a0220506553566928850b4dd132b5b037efea52e9e2669e33004e8a00990fab6bb5c0efdfd80afaba69444eb7fa57f500af731253e5a24fbbbdaf5ab506b800a5f606bd90de3803b44b1b931dde468a6c96a8d74f19a68f90e19d0d2d2638e8cc3a6510ac0d87d5f12353b941b0a9218bbe03a3166648abd9bc72a7c6fd3621cbccabc30d37e36c6596d195508ab3bcfefd0aafc563ef55dc72e72d98952f30115250386f741081952cbd"), h("deee57234dd8efab5bd96d1e311961bea857d47d0c00dc56fe665657e2d42c49c8ee4af6e46c40ff6b75ad902b36eafb70569a293391f949eb02a5ec7ac9f34658eda672cff0988d4bf75590d08cbbfc3d823197540c05521989ed4e2a6f332f390e8aff560116ecbff72c1c0a9185b3cd164fb26b8524b96f466ad8ddf7aea5"), h("c7abba3fe6b1b69c807034a18131b89d8273ee83938c7c35de902b6e8d6ab6977ec8492af3bd19cf19ccd8645778ccf9a62096bb39f0007d9af415e1686a92367d83867b024bbb23f6930f6dadcf55a13869b9cefc198fd1c2eea173b7d21a1c114765aca237ecfb03c3368dd38830c5a44c321290d6dbabab584524f37f88b7"), h("a1436865717aec64d91c7f82c7a1c4c356a3b26282bc5ca7d17fd615dd4ffe79a1903f4a3a12d531ef5a4123791f50fc7257334d7ab0add47adc7f8a81887522fe516b86c24519159d4e5de753f57a470d7790c817545ac4f9147d457e0cd2c9e64c4ee04626a39ebf7eddb9ab2b79bc872f0c97d48f8bf1583d682d58e442c1"), h("a1701b7aa70f70d2409678374cb9e2c6973f1ccd8d72bccae15437897f1594e41041e7c6aea36a46a459976c29bd261d83503e0ecadd5dc8308cc1542a945ffb66a7fd075fe7d33b5495ba97b73c37c3ce54cd42a95a118a4bcd9d046ecf9504b483c1953ee370dbd342f6ccdd06f448187af2d148023042309b81ec4a640729"), h("09c7d5935cf4af698698c97038f3aa7905af6662b6ab157ae6e75e0e0880e7199f2f7ad0a6da3d10b3eab446a233e41167fcc6b742a8db7d4182b7e20f633d3706469a96e17f3f424549d343c8f426875d4c924593052385411d4b3aa1a00032c29d943f243f23e07990f0e136133c077693ca1c6fbcac2c37a1bc5bb12ae165")].
rsa_pub() -> [h("010001"), h("ade0d12176f49e8fc4c4a8d0182cf02ea2ee76c61bca35a2fc831597ce4db8b004d133005302bfed2b190264b6aee98a2054ab0922fc277c4cb2c52773f451f071b9072db423b181a4f8011a5694ae6a4eb4d89e29a26f3d83935fc588f9368d86f0587d36ecc214aa4d81621351861197b71813c93a72069b39ebe43d4987fc78aaecca803af30508825d90f9c117110550bbab84adca39664b3115a43261a29547cd6dfb4fcfb915df6cd71fcfc031fbf3769372351b27f63c2f6cbe5fc8f128420532e5744332ea853f697df50f1dfd5eb1e7219da47a8baa37752e604f97eba4cac9e22e7e40ef450062460dc59441a62eda0098d75d0900d7cc83b07ff3")].
rsa_pkcs1_sha256() -> h("157455324bfc9f0cf2acb5f955cbccdc7ec897e60d320a7ca11cac79d4252f361c4983845bf2467e19d0abf15cba4f717de652e6f3a009478191fcf508da746725bcca8982054980bd1977a1d11820d5b4f7b4b75c762d690de4b74f05262940beaabf796c16dc81851ab2a334f61c3371eee99cb6f26d500178288eed88892066414a554ea6e90ffb5c8086bee9ca1f4fbb3abea312b2f21b9743a878e3ee100a3f9bdcae11fcd47b0239207a64b1c8609b9499a9f11847c662e9020501ae2b9c6d007718ede2111dcef11f0ce6f0eedf6597aa58929472a5ad240f63c76ce143eda5c98710cb4a6818e23916f156d6954aeaa49211a4792f5addfd89f93694").
rsa_pss_sha384() -> h("5dc08a1c1297fae28078ed57a56262305bbc7026033162df722984585d437771504f2ad189a4170f0cf799e8ffbef4ea705622daf4a670aaf638726177dc7079bb6b48d6f4fbda12dfa93a78eff279194b9a98bca1d0d831a9e8556b46bd7720b5877c58b7165a0fe81b50a2ef5fe8ef8ba15367326856761139a42a5fe066e236fdf3ea8941919a66903bd302342fe56b91bf751a58054dc4bcedef155077f755abb4295ea824b52c04d9933205b8da904e829db787d0f535ba279339dac942d02f03e3eeb8a96ffc16cd05e5400a820e290f9a6005f2e7bf2d31ebb46c0e8611230e17b9cb73985af84332c4032a1176d5e0670a469c8ddbbfe0c79e00e6aa").
ec(secp256r1) -> {h("045f23f2910f4207421faee12a3ad5803c73d0a333479401427944b25a7ba75a080c2a5d318da51529958e923820f2130b93131f0bbbb50ec79cf0e534242221db"), h("9ae04565648d46a3f5bf99333ec5f73f2edc9df6ca6c1149514089d54f1919e4"), sha256, h("3045022100ae3f228d09c521996540600a29bcdda85a59c0b98be65f8f3a54ac3656f9b85102204191d51294e1c07f173b6ee09b8541608e331ca575a4c4e7f79956cb183ca2ef")};
ec(secp384r1) -> {h("0433b3f1075e6c2f1c04f3efa93f2c2d7f10527d0aabe04d5e4eb754165d37afc4a618e2aa63f059e640718685bf4b491a1d1432f07a21aead605371439d266d5ba1a1fbabdff5eb8837b9dee2d1c9364edb702c26177c921528565e9deb71bbb5"), h("66b1b9fd56c69ec4ae61126d5ec9400867d2b258e5beb43ef6e66bc6e1c2467aa9cd797162f8ff84faa9bb1f3288ffd6"), sha384, h("3064023033d4fb3e33adb2ad3c3207372d0789b0408cdfba445c2cfd137471cf331e2ce4e84c5ce9a172dfe5ce404458c1fa5e9c023028e186b4fdda0b1f1ceb6e4d184bc694011aa6039c5020c54a5378a4c22e2ddcac6fdd9706b10c51967d505f7ac2e1bb")};
ec(secp521r1) -> {h("0401b17ea5bcc5016423467b8d7f71a23fa04e847768bfef614156fe79c95398c9bd9e844c28e687990c005d22c618bcf303847719dcb3a2001959079e07e6f63a026800d3a202057746fba0e4ce15d123340aa8c2d8365e7791e41e60ab2d123b0c02891c0d68b9bbe4e7441e9ca2e734c6a32f0ce4617effbc8b89e8dbc9345eddf80245"), h("019c231aaba82b619311e468c80b6846c7c231ba73f53f9e4cc7a78eff001523ae7ff0d4e42972530337ad2959d59dd6f55998b28b4573ae3257b6e42296041f3754"), sha512, h("308188024201f366dbb571db2990c56566974a689354bbb9d58c9a5f897d9cd32d3388b041ac929ac43765f486982bb0003b33551619c90023bd24b1728a874b57ce062d21885a024201ee95acdd769b6647aa47d315cfb3ef6c690c0ad48749f21b6dd70f8cb9560b27d64e1f7beca0a8b3982f2e1a1d85b40896956cc9b401b8ddfc4087a88c9fa428e6")}.
ed() -> {h("b82603de88be7887ca0f4c6fc08b5225496bccecb65ddf1ede07a84582246c19"), h("28e000c48cebceebf0fbd005a30a5b2de480ca6fb9b3c0140e52c673ac977874"), h("a6a3c53d3c362e816da313ad66ee3d83a301056181846689518232a6056f4a2e9979907d45aadf8d2dafc68fb1092747fac8c830b697670272761034306f190a")}.
stream() -> {h("e67cbb794f91301563e19a36d11b4cfbdabab37d9fcdac1a7d2be69500f82ded"), h("c567d5989d4a6306e3ae81d902accf1e"), h("36f96badcfd7efcb70605e2037a63632a4c478aa86128f3960e8fc913bd6e07c41d1cf88ff5f56c23fe0b13b5491b5df0be4775a6c4e850c4e680f2f80540bc37c83a9b033653c980336c8680511483dec24e813f294f0714c5528577beb85d72d293577"), h("218e8764bd70d6fde1bf4081d5aa9bfd0340ec3a8f314048a77bdc6b1a6c1692dcb530a8f7ff7e2feda7d2a25a19a7cf06e666c56838be8885a3343ab4ef2eb7fccd847aeca63a6936a3a64ceea3cdf28c1a7613a1fb21745f20e473313489c869d39662"), h("a8d03afbffdd835f5afc8e5bc6cccd668d84285820f0ffeda06fa69d46a9f1e0c827b835aac14b92abdf43a7e52959a24381d884be72d1357cff15b95b1ac946b8a47b1cb33138c8c2665b9b3f6420aeb19c21c32d671515e78331fa02e702b4"), h("c4b52970734b82c633f1799f76c2ec6802fff33d5668058b7ff7e876ea7aa7a6138ea57ece0cc40d716d54c1581d73d20e32cc191152134cae0b2e92bde9a3bbd9398938bbc900bf9b63a3b2721858665f30e6d3ee4eb5f1f480ce156f8fcee7")}.
