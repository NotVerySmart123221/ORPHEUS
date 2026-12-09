use orpheus_macro::OpcodeEnum;

#[derive(Debug, Clone, Copy, PartialEq, Eq, OpcodeEnum)]
#[Opcode(repr = "u32")]
#[repr(u32)]
enum Crc {
    SocialOut = 0x75d3_2ae2,
    RankedOut = 0x17cc_bfb2,
    Ranked = 0x2372_a2e8,
    GalleryOut = 0xb688_70b8,
    ProgressionOut = 0x7f4f_46cb,
    NameQuery = 0x46dc_9706,
    Owl = 0xeb45_ad29,
    CustomGameBrowser = 0x783e_e77a,
    CustomGames = 0x2128_6b49,
    Game = 0xa6e5_3896,
    MatchLobbyOut = 0x8887_16d3,
    MatchLobby = 0x1cfb_43cd,
    MatchMake = 0x1c6e_c712,
    Queue = 0xb4f8_bc62,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, OpcodeEnum)]
#[repr(u64)]
#[Opcode(repr = u64)]
pub enum Opcode {
    ReqChatPost = make_opcode(Crc::SocialOut, 21700),
    ReqChatGetMember = make_opcode(Crc::SocialOut, 21701),

    ReqSettingsBlock78 = make_opcode(Crc::SocialOut, 22200),
    ReqSettingsBlock108 = make_opcode(Crc::SocialOut, 22201),
    ReqSettingsBlock10D = make_opcode(Crc::SocialOut, 22202),
    ReqSettingsBlock120 = make_opcode(Crc::SocialOut, 22203),
    ReqSettingsValues = make_opcode(Crc::SocialOut, 22204),
}
const fn make_opcode(crc: Crc, id: u32) -> u64 {
    ((crc as u64) << 32) | (id as u64)
}
#[test]
fn test_opcode_enum() {
    // 1. 验证 Crc 变体值与反查
    assert_eq!(Crc::SocialOut.value(), 0x75d3_2ae2);
    assert_eq!(Crc::SocialOut.name(), "SocialOut");
    assert_eq!(Crc::from_value(0x75d3_2ae2), Some(Crc::SocialOut));
    assert_eq!(Crc::get_name(0x75d3_2ae2), Some("SocialOut"));
    assert_eq!(Crc::from_value(0x0000_0000), None);
    assert_eq!(Crc::get_name(0x0000_0000), None);
    assert_eq!(Crc::ALL.len(), 14);

    // 2. 验证 Opcode 位拼接（高 32 位为 Crc，低 32 位为 id）
    let expected_chat_post: u64 = ((0x75d3_2ae2_u64) << 32) | 21700_u64;
    let op = Opcode::ReqChatPost;
    assert_eq!(op.value(), expected_chat_post);
    assert_eq!((op.value() >> 32) as u32, Crc::SocialOut.value());
    assert_eq!((op.value() & 0xffff_ffff) as u32, 21700);

    // 3. 验证 Opcode 正向与反向查询
    assert_eq!(op.name(), "ReqChatPost");
    assert_eq!(
        Opcode::from_value(expected_chat_post),
        Some(Opcode::ReqChatPost)
    );
    assert_eq!(Opcode::get_name(expected_chat_post), Some("ReqChatPost"));
    assert_eq!(Opcode::from_value(u64::MAX), None);
    assert_eq!(Opcode::get_name(u64::MAX), None);

    // 4. 验证 ALL 与 iter() 顺序及完整性
    let collected: Vec<Opcode> = Opcode::iter().copied().collect();
    assert_eq!(collected, Opcode::ALL.to_vec());
    assert_eq!(Opcode::ALL.len(), 7);
    assert_eq!(Opcode::ALL.last().copied(), Some(Opcode::ReqSettingsValues));
}
