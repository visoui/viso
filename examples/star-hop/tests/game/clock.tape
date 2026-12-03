# The round ends when the clock runs out; Space a moment later starts the
# next, with the clock full again.
seed 1
2698: expect Hop.phase == "playing"
2699: expect Hop.phase == "over"
# Too soon: the card is still being read.
2710: tap Jump
2711: expect Hop.phase == "over"
2760: tap Jump
2760: expect Hop.phase == "playing"
2760: expect Hop.left == 2700
