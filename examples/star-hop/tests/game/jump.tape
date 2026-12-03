# Space jumps from the floor, and only from the floor.
seed 1
30: tap Jump
31: expect Hop.jumps == 1
# Still in the air: no second jump.
60: tap Jump
61: expect Hop.jumps == 1
# Back on the floor.
150: tap Jump
151: expect Hop.jumps == 2
