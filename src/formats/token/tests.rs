use std::collections::HashMap;

use super::TokenHash;

#[test]
fn a_hash_is_equal_only_to_the_hash_of_the_same_token_and_hashes_alike() {
    assert_eq!(TokenHash::of("old"), TokenHash::of("old"));
    assert_ne!(TokenHash::of("old"), TokenHash::of("olc"));
    assert_ne!(TokenHash::of("old"), TokenHash::written(""));
    assert_eq!(
        TokenHash::written(TokenHash::of("old").as_str()),
        TokenHash::of("old")
    );

    let owners = HashMap::from([(TokenHash::of("old"), "ana")]);
    assert_eq!(owners.get(&TokenHash::of("old")), Some(&"ana"));
    assert_eq!(owners.get(&TokenHash::of("new")), None);
}
