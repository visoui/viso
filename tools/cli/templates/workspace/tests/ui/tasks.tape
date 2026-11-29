# A task is added, counted, and ticked off.
expect "All done"
click button "Add"
expect "A task needs a title."
click text_field "New task"
type "  Water   the plants "
click button "Add"
expect "1 task left"
click checkbox "Water the plants"
expect checkbox "Water the plants" checked
expect "All done"
