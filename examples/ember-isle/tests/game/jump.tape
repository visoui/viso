# Space jumps from the ground, and only from the ground.
seed 1
5: tap Start
60: tap Jump
61: expect Isle.jumps == 1
70: tap Jump
71: expect Isle.jumps == 1
180: tap Jump
181: expect Isle.jumps == 2
