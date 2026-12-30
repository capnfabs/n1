# syncdraw: disable native mobile gestures

Disable native iOS / mobile gestures, e.g. scroll, double tap to select / zoom. Some of those get in the way of drawing.

`#board` already has `touch-action: none`, which isn't enough; we probably need to do this to the whole page. Check on a real iPhone.

Only checked in the iOS Simulator so far, not on a real iPhone.
