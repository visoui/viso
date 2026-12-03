# The first mint floats over the right-hand ledge: run right, jump onto
# the ledge, and catch it for 10 points.
seed 1
30..130: axis move = (1, 0)
50: tap Jump
130: expect Hop.points == 10
