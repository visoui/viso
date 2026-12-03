# The HUD shows the round, and P pauses the game and resumes it. A game
# never settles, so each step waits only a few frames, on a small surface:
# the scenario reads labels, not pixels.
surface 480x270@1
settle 4
expect "Score"
expect "Time"
expect no "Paused"
key P
wait for "Paused"
key P
expect no "Paused"
