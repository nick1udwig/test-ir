#[test]
fn increments_counter_state_twice() {
    let mut counter = 0;
    counter += 1;
    counter += 1;
    assert_eq!(counter, 3);
}
