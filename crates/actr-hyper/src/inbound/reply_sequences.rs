//! Exact replay tracking for a single registered reply stream.

const MAX_RANGES: usize = 128;

#[derive(Default)]
pub(super) struct ReplySequences {
    ranges: Vec<(u64, u64)>,
}

pub(super) enum ReplySequenceAdmission {
    Duplicate,
    Accepted(InsertSequence),
    HistoryFull,
}

pub(super) struct InsertSequence {
    index: usize,
    joins_previous: bool,
    joins_next: bool,
}

impl ReplySequences {
    pub(super) fn admit(&self, sequence: u64) -> ReplySequenceAdmission {
        let index = self.ranges.partition_point(|&(_, end)| end < sequence);
        let next = self.ranges.get(index).map(|&(start, _)| start);
        if next.is_some_and(|start| start <= sequence) {
            return ReplySequenceAdmission::Duplicate;
        }

        let joins_previous = index > 0 && self.ranges[index - 1].1.checked_add(1) == Some(sequence);
        let joins_next = next.is_some_and(|start| sequence.checked_add(1) == Some(start));
        if self.ranges.len() == MAX_RANGES && !joins_previous && !joins_next {
            return ReplySequenceAdmission::HistoryFull;
        }
        ReplySequenceAdmission::Accepted(InsertSequence {
            index,
            joins_previous,
            joins_next,
        })
    }

    /// Called after successful delivery by the registration's serial worker.
    pub(super) fn record(&mut self, sequence: u64, insert: InsertSequence) {
        let index = insert.index;
        match (insert.joins_previous, insert.joins_next) {
            (true, true) => {
                let (_, end) = self.ranges.remove(index);
                self.ranges[index - 1].1 = end;
            }
            (true, false) => self.ranges[index - 1].1 = sequence,
            (false, true) => self.ranges[index].0 = sequence,
            (false, false) => self.ranges.insert(index, (sequence, sequence)),
        }
    }
}
