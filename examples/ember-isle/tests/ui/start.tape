# The title waits for Enter; Enter starts a round, and the HUD comes up.
# A game never settles, so each step waits only a few frames, on a small
# surface: the scenario reads labels, not pixels.
surface 480x270@1
settle 4
expect "Press Enter to play"
expect no "Embers"
key Enter
wait for "Embers"
expect "0 / 8"
expect "3 lives"
expect no "Press Enter to play"
