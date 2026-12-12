use owc_membership::{ListSettings, Lists};

#[test]
fn taking_a_list_opens_earlier_gaps_even_for_shifts_worked_out_here() {
    let settings = ListSettings::default();
    let mut ours = Lists::first([1; 32], [2; 32], 10);
    ours.advance(12, &settings);
    let mut other = Lists::first([3; 32], [4; 32], 12);
    other.advance(12, &settings);
    let mark = other.last_fixed().unwrap();
    let ranking = other.fixed_ranking(&mark).unwrap().clone();
    ours.take_base(&mark, 12, 12, ranking.clone(), &settings)
        .unwrap();
    assert_eq!(ours.complete_from(), Some(12));
    let mut earlier = mark;
    earlier.shift = 11;
    ours.take_fixed(&earlier, ranking, &settings).unwrap();
    assert_eq!(ours.complete_from(), Some(10));
    ours.advance(15, &settings);
    assert_eq!(ours.complete_from(), Some(11));
}
