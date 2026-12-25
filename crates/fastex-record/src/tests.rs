use super::*;

/// Numbers that repeat for the same seed.
struct Random(u64);

impl Random {
    fn below(&mut self, n: u64) -> u64 {
        self.0 = self.0.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(0x1405_7b7e_f767_814f);
        (self.0 >> 33) % n
    }

    fn flag(&mut self) -> bool {
        self.below(2) == 0
    }

    fn number(&mut self) -> u32 {
        let bits = self.below(33);
        (self.below(1 << 30) << 2 | self.below(4)).checked_shr(32 - bits as u32).unwrap_or(0) as u32
    }

    fn place(&mut self) -> Pos {
        Pos { file: self.below(3) as u32, line: 1 + self.below(4) as u32, column: self.below(2) as u32 }
    }
}

fn random_record(random: &mut Random, len: usize) -> (Record, Vec<Event>) {
    let (mut record, mut expected) = (Record::default(), Vec::new());
    for _ in 0..len {
        let (site, end, name, level) = (random.place(), random.place(), random.number(), random.below(300) as u16);
        let event = match random.below(24) {
            0 => Event::Define { name, site, level, meaning: random.number(), implicit: random.flag() },
            1 => Event::Restore { name, retained: random.flag() },
            2 => Event::Catcodes { at: end, table: name },
            3 => Event::Line { file: site.file, line: site.line, paragraph: random.flag() },
            4 => Event::Call { name, site, math: random.flag() },
            5 => Event::Lookup { name, site, end, defined: random.flag() },
            6 => {
                let kind =
                    [OpenKind::Input, OpenKind::Read, OpenKind::Image, OpenKind::Lines][random.below(4) as usize];
                Event::Open { path: name, kind, site, end }
            }
            7 => Event::Write { file: name, hash: random.0, site },
            8 => {
                let kinds = [
                    MessageKind::Error,
                    MessageKind::Overfull,
                    MessageKind::Underfull,
                    MessageKind::Terminal,
                    MessageKind::Unsupported,
                ];
                let kind = kinds[random.below(5) as usize];
                record.push_message(kind, name, site, end, Arc::from([site, end]));
                expected.push(record.last().unwrap());
                continue;
            }
            9 => Event::Math { at: end, entering: random.flag(), display: random.flag() },
            10 => Event::Count { register: name as u16, value: name as i32, level, site, end },
            11 => Event::Group { open: random.flag(), level, site, at: end },
            12 => Event::Paragraph { open: random.flag(), direct: random.flag(), at: end },
            13 => Event::LineBreak,
            14 => Event::LineEnd { value: name as i32 },
            15 => {
                let target = random.flag().then_some(random.0);
                Event::Outline { count: name as i32, title: random.number(), target, site }
            }
            16 => Event::Destination { target: random.0, site },
            17 => {
                let classes = [
                    MathClass::Ordinary,
                    MathClass::Operator,
                    MathClass::Relation,
                    MathClass::Opening,
                    MathClass::Closing,
                    MathClass::Punctuation,
                ];
                Event::Atom { name, class: classes[random.below(6) as usize] }
            }
            18 => Event::MathArgument,
            21 => Event::Row { name },
            22 => Event::NoAlign { name },
            23 => Event::WideSpace { name },
            19 => Event::Span { site },
            20 => Event::Argument { at: end },
            24 => Event::Beginning { site },
            _ => Event::Material { site },
        };
        record.push(event);
        expected.push(event);
    }
    (record, expected)
}

fn entries(record: &Record) -> Vec<Event> {
    record.entries().collect()
}

fn stacks_of(events: &[Event]) -> Vec<Vec<Pos>> {
    let of = |e: &Event| match *e {
        Event::Message { site, end, .. } => Some(vec![site, end]),
        _ => None,
    };
    events.iter().filter_map(of).collect()
}

fn stacks(record: &Record) -> Vec<Vec<Pos>> {
    record.stacks.iter().map(|s| s.to_vec()).collect()
}

/// `events` as the entries of a record of their own.
fn renumbered(events: &[Event]) -> Vec<Event> {
    let mut messages = 0..;
    let number = |mut e: Event| {
        if let Event::Message { stack, .. } = &mut e {
            *stack = messages.next().unwrap();
        }
        e
    };
    events.iter().copied().map(number).collect()
}

#[test]
fn entries_unpack_as_they_were_packed() {
    let mut random = Random(1);
    for len in [0, 1, 2, 255, 256, 257, 258, 3000] {
        let (record, expected) = random_record(&mut random, len);
        assert_eq!(record.len(), len);
        assert_eq!(entries(&record), expected);
        assert_eq!(record.last(), expected.last().copied());
        for i in [0, 1, 255, 256, 257, len.saturating_sub(1), len] {
            assert_eq!(record.get(i), expected.get(i).copied(), "entry {i} of {len}");
            assert!(record.entries_from(i).eq(expected[i.min(len)..].iter().copied()), "from {i} of {len}");
        }
        assert!(record.entries_reversed().eq(expected.iter().rev().copied()));
    }
}

#[test]
fn the_largest_numbers_survive() {
    let far = Pos { file: u32::MAX, line: u32::MAX, column: u32::MAX };
    let events = [
        Event::Define { name: u32::MAX, site: far, level: u16::MAX, meaning: u32::MAX, implicit: true },
        Event::Count { register: u16::MAX, value: i32::MIN, level: u16::MAX, site: far, end: far },
        Event::Count { register: 0, value: i32::MAX, level: 0, site: Pos::default(), end: far },
        Event::Write { file: u32::MAX, hash: u64::MAX, site: far },
    ];
    assert_eq!(entries(&events.into_iter().collect()), events);
}

#[test]
fn a_truncated_record_goes_on_as_if_it_had_ended_there() {
    let mut random = Random(2);
    for cut in [0, 1, 255, 256, 257, 511, 512, 700, 999, 1000] {
        let (mut record, expected) = random_record(&mut random, 1000);
        let whole = record.clone();
        record.truncate(cut);
        assert_eq!(entries(&record), expected[..cut]);
        assert_eq!(stacks(&record), stacks_of(&expected[..cut]));
        record.append(&whole, cut..1000, &mut |p| p);
        assert_eq!(entries(&record), expected, "cut at {cut}");
        assert_eq!(stacks(&record), stacks_of(&expected));
        assert_eq!(entries(&whole), expected, "the clone is as it was");
    }
}

#[test]
fn the_last_entry_can_change_after_a_truncation_too() {
    let site = Pos { file: 1, line: 2, column: 3 };
    let mut record = Record::default();
    record.push_message(MessageKind::Error, 7, site, site, Arc::from([site]));
    record.push(Event::Restore { name: 1, retained: false });
    let Some(Event::Restore { retained, .. }) = record.last_mut() else { panic!() };
    *retained = true;
    assert_eq!(record.get(1), Some(Event::Restore { name: 1, retained: true }));
    record.truncate(1);
    let Some(Event::Message { text, .. }) = record.last_mut() else { panic!() };
    *text = 8;
    assert_eq!(entries(&record), [Event::Message { kind: MessageKind::Error, text: 8, site, end: site, stack: 0 }]);
    assert_eq!(record.stacks.len(), 1);
}

#[test]
fn a_message_given_another_text_leaves_all_else_as_it_was() {
    let (original, mut expected) = random_record(&mut Random(5), 2000);
    let mut record = original.clone();
    let messages: Vec<usize> = (0..2000).filter(|&i| matches!(expected[i], Event::Message { .. })).collect();
    for &i in messages.iter().step_by(3).chain(messages.last()) {
        record.set_text(i, 77_777);
        let Event::Message { text, .. } = &mut expected[i] else { unreachable!() };
        *text = 77_777;
    }
    let stacks_before = stacks(&original);
    assert_eq!(entries(&record), expected);
    assert_eq!(stacks(&record), stacks_before);
}

#[test]
fn appended_entries_are_moved_and_their_messages_renumbered() {
    let mut random = Random(3);
    let (from, expected) = random_record(&mut random, 2000);
    let (onto, before) = random_record(&mut random, 300);
    let mut down = |p: Pos| if p.file == 1 { Pos { line: p.line + 10, ..p } } else { p };
    for range in [0..2000, 100..2000, 256..1024, 300..301, 5..5, 700..1999] {
        let mut record = onto.clone();
        record.append(&from, range.clone(), &mut down);
        let mut wanted = before.clone();
        wanted.extend(expected[range].iter().map(|e| e.moved(&mut down)));
        assert_eq!(entries(&record), renumbered(&wanted));
        assert_eq!(stacks(&record), stacks_of(&wanted));
    }
}

#[test]
fn blocks_are_shared_until_a_place_in_them_moves() {
    let at = |line| Pos { file: 1, line, column: 0 };
    let record: Record = (0..1024).map(|i| Event::Call { name: i, site: at(i), math: false }).collect();
    let mut appended = Record::default();
    let mut from_line_600 = |p: Pos| if p.line >= 600 { Pos { line: p.line + 1, ..p } } else { p };
    appended.append(&record, 0..1024, &mut from_line_600);
    assert!(appended.shares_entry(&record, 0) && appended.shares_entry(&record, 511));
    assert!(!appended.shares_entry(&record, 512), "its block holds entry 600");
    assert_eq!(appended.shared_with(&record), 512);
    assert_eq!(appended.get(599), record.get(599));
    assert_eq!(appended.get(600), Some(Event::Call { name: 600, site: at(601), math: false }));

    let mut rewritten = record.clone();
    rewritten.rewrite(|event, _| {
        if let Event::Call { name: 300, site, .. } = event {
            *site = at(9000);
        }
    });
    assert!(rewritten.shares_entry(&record, 0) && rewritten.shares_entry(&record, 512));
    assert_eq!(rewritten.shared_with(&record), 256);
    assert_eq!(rewritten.get(300), Some(Event::Call { name: 300, site: at(9000), math: false }));
    assert_eq!(record.get(300), Some(Event::Call { name: 300, site: at(300), math: false }));
}

#[test]
fn a_rewrite_reaches_the_stacks() {
    let place = Pos { file: 1, line: 1, column: 1 };
    let mut record = Record::default();
    record.push_message(MessageKind::Error, 0, place, place, Arc::from([place]));
    record.rewrite(|_, stack| *stack.expect("a message has a stack") = Arc::default());
    assert!(record.stacks[0].is_empty());
}

#[test]
fn entries_at_one_place_take_a_few_bytes_each() {
    let site = Pos { file: 1, line: 10, column: 20 };
    let define = |i: u32| Event::Define { name: 40_000 + i % 50, site, level: 3, meaning: 60_000, implicit: false };
    let record: Record = (0..100_000).map(define).collect();
    assert!(record.packed_bytes() < 900_000, "{} bytes", record.packed_bytes());
}
