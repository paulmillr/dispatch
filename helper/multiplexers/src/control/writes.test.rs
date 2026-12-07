use crate::{
    control::Writes,
    testing::{Random, fixture},
};

fn inputs() -> Vec<Vec<u8>> {
    fixture("herdr-native22")
        .into_iter()
        .filter(|(received, channel, _)| !received && channel == "native")
        .map(|(_, _, bytes)| bytes)
        .collect()
}

#[test]
fn short_writes_keep_bytes_tokens_and_credit_in_order() {
    let inputs = inputs();
    let limit = inputs.iter().map(Vec::len).sum();
    for seed in 0..100 {
        let mut random = Random::new(seed);
        let mut queue = Writes::new(limit);
        for (id, bytes) in inputs.iter().enumerate() {
            queue
                .push((id, format!("guard{id}")), bytes.clone())
                .unwrap();
        }
        let mut sent = Vec::new();
        let mut done = Vec::new();
        let mut retained = limit;
        for _ in 0..limit + inputs.len() {
            let Some((token, remaining)) = queue.front() else {
                break;
            };
            let id = token.0;
            let size = 1 + random.below(remaining.len());
            sent.extend_from_slice(&remaining[..size]);
            let completed = queue.advance(size);
            if sent.len() == inputs[..=id].iter().map(Vec::len).sum() {
                assert_eq!(completed, Some((id, format!("guard{id}"))));
                retained -= inputs[id].len();
                done.push(id);
            } else {
                assert_eq!(completed, None);
            }
            assert_eq!(queue.retained(), retained);
        }
        assert_eq!(
            (sent, done, queue.retained(), queue.front()),
            (inputs.concat(), vec![0, 1], 0, None)
        );
    }
}

#[test]
fn cancellation_distinguishes_partial_and_unsent_calls() {
    let inputs = inputs();
    let limit = inputs.iter().map(Vec::len).sum();
    for written in 0..inputs[0].len() {
        let mut queue = Writes::new(limit);
        for (id, bytes) in inputs.iter().enumerate() {
            queue.push(id, bytes.clone()).unwrap();
        }
        assert_eq!(queue.advance(written), None);
        assert_eq!(queue.cancel(), vec![(0, written), (1, 0)]);
        assert_eq!((queue.retained(), queue.front()), (0, None));
        queue.push(2, inputs[0].clone()).unwrap();
        assert_eq!(queue.advance(inputs[0].len()), Some(2));
        assert_eq!((queue.retained(), queue.front()), (0, None));
    }
}

#[test]
fn backpressure_keeps_existing_items_and_empty_input_can_complete() {
    let inputs = inputs();
    let mut queue = Writes::new(inputs[0].len());
    queue.push(0, inputs[0].clone()).unwrap();
    assert_eq!(queue.push(1, inputs[0].clone()), Err(1));
    assert_eq!(queue.push(3, Vec::new()), Ok(Some(3)));
    assert_eq!(
        (queue.retained(), queue.front()),
        (inputs[0].len(), Some((&0, inputs[0].as_slice())))
    );
    assert_eq!(queue.advance(inputs[0].len()), Some(0));
    assert_eq!(queue.push(2, Vec::new()), Ok(Some(2)));
    assert_eq!((queue.retained(), queue.front()), (0, None));
}

#[test]
#[should_panic(expected = "write acknowledgement exceeds pending bytes")]
fn over_acknowledgement_is_a_host_bug() {
    let inputs = inputs();
    let mut queue = Writes::new(inputs[0].len());
    queue.push(0, inputs[0].clone()).unwrap();
    queue.advance(inputs[0].len() + 1);
}

#[test]
fn discarding_one_partial_item_preserves_the_following_queue() {
    let inputs = inputs();
    for count in 0..inputs[0].len() {
        let mut queue = Writes::new(inputs.iter().map(Vec::len).sum());
        queue.push(10, inputs[0].clone()).unwrap();
        queue.push(11, inputs[1].clone()).unwrap();
        queue.advance(count);
        assert_eq!(queue.discard(), Some((10, count)));
        assert_eq!(
            (queue.front(), queue.retained()),
            (Some((&11, inputs[1].as_slice())), inputs[1].len())
        );
        assert_eq!(queue.advance(inputs[1].len()), Some(11));
        assert_eq!(
            (queue.discard(), queue.cancel(), queue.retained()),
            (None, vec![], 0)
        );
    }
}
