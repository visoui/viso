# Walking east into the nearest ember gathers it.
seed 1
5: tap Start
30..230: axis move = (0.99, 0.14)
230: expect Isle.gathered == 1
