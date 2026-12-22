//! How hoppers reach a mod block's slots with Container.canPlaceItem / canTakeItem / getMaxStackSize rules: an ITEMS
//! handler asked ahead of the game's own, reading and writing the block entity's item slots directly.
use mod_api::{BlockEntityRef, BlockEntityTypeKey, BlockSide, Direction, ItemResource, Registrar, ResourceHandler, ServerHost, Transaction};

/// The rules of one block: its slot count, the most one slot holds, whether `stack` may go into `slot`, and
/// whether `slot` may be taken from through `side`.
#[derive(Clone, Copy)]
pub(crate) struct Rules {
    pub slots: usize,
    pub max: u32,
    pub place: fn(&mut dyn ServerHost, &BlockSide, BlockEntityRef, usize, &ItemResource) -> bool,
    pub take: fn(usize, Option<Direction>) -> bool,
}

pub(crate) fn register(r: &mut dyn Registrar, be: &BlockEntityTypeKey, rules: Rules) {
    r.block_entity_capability_before_game(&mod_api::ITEMS, be, move |_, _, _, offer| {
        offer.offer(move |host, at| {
            let be = host.block_entity(at.level, at.pos);
            Box::new(Handler { at, be, rules })
        });
    });
}

struct Handler {
    at: BlockSide,
    be: Option<BlockEntityRef>,
    rules: Rules,
}

/// The count a slot holding `have` of an item may take more of, given the slot and item limits.
fn room(have: u32, slot_max: u32, item_max: u32) -> u32 {
    slot_max.min(item_max).saturating_sub(have)
}

impl Handler {
    fn slot(&self, host: &mut dyn ServerHost, i: usize) -> Option<mod_api::ItemStack> {
        if i >= self.rules.slots {
            return None;
        }
        self.be?.item_slot(&*host, i as u32).ok().flatten()
    }

    fn write(&self, host: &mut dyn ServerHost, tx: &Transaction, i: usize, stack: Option<mod_api::ItemStack>) -> bool {
        let Some(be) = self.be else { return false };
        let ok = be.set_item_slot(host, tx, i as u32, stack).is_ok();
        if ok {
            let _ = be.set_changed(host);
        }
        ok
    }
}

impl ResourceHandler<ItemResource> for Handler {
    fn size(&self, _: &mut dyn ServerHost) -> usize {
        self.be.map_or(0, |_| self.rules.slots)
    }

    fn resource(&self, host: &mut dyn ServerHost, i: usize) -> Option<ItemResource> {
        self.slot(host, i).map(|s| ItemResource::of(&s))
    }

    fn amount(&self, host: &mut dyn ServerHost, i: usize) -> u32 {
        self.slot(host, i).map_or(0, |s| s.count())
    }

    fn capacity(&self, host: &mut dyn ServerHost, _: usize, r: &ItemResource) -> u32 {
        self.rules.max.min(host.max_stack_size(r.item()).unwrap_or(64))
    }

    fn is_valid(&self, host: &mut dyn ServerHost, i: usize, r: &ItemResource) -> bool {
        i < self.rules.slots && self.be.is_some_and(|be| (self.rules.place)(host, &self.at, be, i, r))
    }

    fn insert(&self, host: &mut dyn ServerHost, tx: &Transaction, i: usize, r: &ItemResource, amount: u32) -> u32 {
        if amount == 0 || !self.is_valid(host, i, r) {
            return 0;
        }
        let cur = self.slot(host, i);
        if cur.as_ref().is_some_and(|c| !r.matches(c)) {
            return 0;
        }
        let have = cur.as_ref().map_or(0, |c| c.count());
        let n = amount.min(room(have, self.rules.max, host.max_stack_size(r.item()).unwrap_or(64)));
        if n == 0 {
            return 0;
        }
        let mut stack = cur.unwrap_or_else(|| r.as_stack().clone());
        if stack.set_count(have + n).is_err() || !self.write(host, tx, i, Some(stack)) {
            return 0;
        }
        n
    }

    fn extract(&self, host: &mut dyn ServerHost, tx: &Transaction, i: usize, r: &ItemResource, amount: u32) -> u32 {
        if amount == 0 || !(self.rules.take)(i, self.at.side) {
            return 0;
        }
        let Some(mut cur) = self.slot(host, i).filter(|c| r.matches(c)) else { return 0 };
        let n = amount.min(cur.count());
        let left = if cur.count() > n {
            if cur.set_count(cur.count() - n).is_err() {
                return 0;
            }
            Some(cur)
        } else {
            None
        };
        if !self.write(host, tx, i, left) {
            return 0;
        }
        n
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn room_respects_both_limits() {
        assert_eq!(super::room(0, 1, 64), 1);
        assert_eq!(super::room(1, 1, 64), 0);
        assert_eq!(super::room(10, 99, 16), 6);
        assert_eq!(super::room(20, 99, 16), 0);
    }
}
