type Delivery = { id: string; delivery_id: string };

/** Tracks transport receipts for the cards currently in the reminder window. */
export class ReminderReceipts {
  private attempted = new Set<string>();
  private sounded = new Set<string>();

  async accept(
    cards: Delivery[],
    acknowledge: (deliveryIds: string[]) => Promise<string[]>,
  ): Promise<boolean> {
    const activeDeliveries = new Set(cards.map(card => card.delivery_id));
    const activeCards = new Set(cards.map(card => card.id));
    for (const id of this.attempted) if (!activeDeliveries.has(id)) this.attempted.delete(id);
    for (const id of this.sounded) if (!activeCards.has(id)) this.sounded.delete(id);

    const fresh = cards.filter(card => !this.attempted.has(card.delivery_id));
    if (!fresh.length) return false;
    const ids = fresh.map(card => card.delivery_id);
    ids.forEach(id => this.attempted.add(id));
    let accepted: Set<string>;
    try {
      accepted = new Set(await acknowledge(ids));
    } catch (error) {
      ids.forEach(id => this.attempted.delete(id));
      throw error;
    }

    let shouldSound = false;
    for (const card of fresh) {
      if (this.attempted.has(card.delivery_id) && accepted.has(card.delivery_id) && !this.sounded.has(card.id)) {
        this.sounded.add(card.id);
        shouldSound = true;
      }
    }
    return shouldSound;
  }
}
