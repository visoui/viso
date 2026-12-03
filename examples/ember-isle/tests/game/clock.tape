# The title waits for Enter; the round ends when the clock runs out, and
# Enter starts the next.
seed 1
60: expect Isle.mode == "title"
61: tap Start
62: expect Isle.mode == "playing"
7262: expect Isle.mode == "lost"
7300: tap Start
7301: expect Isle.mode == "playing"
7300: expect Isle.ticks_left == 7200
