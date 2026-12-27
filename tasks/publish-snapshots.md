# Publish read-only snapshots of apps

A tool that puts an app in a temporary maintenance mode (no writes), fetches every path the app lists, and publishes the results as a static site. Define how apps list paths and turn off writes, then update sputnik's `houseplant` skill, which has the requirements for apps.

The 'no writes' thing is all about atomicity; if there are other ways of guaranteeing that then I'm cool with those too.
