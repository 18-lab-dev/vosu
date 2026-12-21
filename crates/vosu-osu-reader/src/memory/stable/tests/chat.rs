use super::super::readers::{MAX_TOURNEY_CHAT_CHANNELS, MAX_TOURNEY_CHAT_MESSAGES};
use super::*;

#[test]
fn tourney_chat_skips_corrupt_channels_and_messages() {
    let mut bytes = vec![0; 0x1000];
    let pattern = Pattern::parse(CHAT_PATTERN, false).unwrap();
    for (index, (&byte, &mask)) in pattern.bytes().iter().zip(pattern.mask()).enumerate() {
        bytes[0x100 + index] = if mask == 0 { 1 } else { byte }
    }
    put_u32(&mut bytes, 0x101, 0x200);
    put_u32(&mut bytes, 0x200, 0x300);
    put_u32(&mut bytes, 0x304, 0x400);
    put_i32(&mut bytes, 0x404, 2);
    put_u32(&mut bytes, 0x408, 0x500);
    put_u32(&mut bytes, 0x40c, 0xffff);
    put_u32(&mut bytes, 0x504, 0x600);
    put_string(&mut bytes, 0x600, "#multiplayer");
    put_u32(&mut bytes, 0x510, 0x700);
    put_u32(&mut bytes, 0x704, 0x800);
    put_i32(&mut bytes, 0x70c, 2);
    put_u32(&mut bytes, 0x808, 0x900);
    put_u32(&mut bytes, 0x80c, 0xffff);
    put_u32(&mut bytes, 0x904, 0xa00);
    put_u32(&mut bytes, 0x908, 0xb00);
    put_string(&mut bytes, 0xa00, "hello");
    put_string(&mut bytes, 0xb00, "12:34 User:");
    let mut oversized = bytes.clone();
    put_i32(
        &mut oversized,
        0x404,
        (MAX_TOURNEY_CHAT_CHANNELS + 1) as i32,
    );
    // The signature scan runs beside the captures: wait for it before reading the chat.
    fn scanned(bytes: Vec<u8>) -> StableMemory {
        let mut reader = StableMemory::new(handle(0, bytes), fixture_patterns());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while reader.chat_address == 0 {
            assert!(std::time::Instant::now() < deadline, "scan result unused");
            let _ = reader.tourney_chat(&[]);
            std::thread::yield_now();
        }
        reader
    }
    let mut bounded = scanned(oversized);
    assert!(matches!(
        bounded.tourney_chat(&[]),
        Err(MemoryError::Corrupt {
            context: "tournament chat channels",
            ..
        })
    ));
    let mut oversized_messages = bytes.clone();
    put_i32(
        &mut oversized_messages,
        0x70c,
        (MAX_TOURNEY_CHAT_MESSAGES + 1) as i32,
    );
    let mut bounded_messages = scanned(oversized_messages);
    assert!(matches!(
        bounded_messages.tourney_chat(&[]),
        Err(MemoryError::Corrupt {
            context: "tournament chat messages",
            ..
        })
    ));
    let mut reader = scanned(bytes);
    let result = reader.tourney_chat(&[]).unwrap();
    let ReadStatus::Ready(messages) = result else {
        panic!("{result:?}")
    };
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].time, "12:34");
    assert_eq!(messages[0].name, "User");
    assert_eq!(messages[0].content, "hello");
}
