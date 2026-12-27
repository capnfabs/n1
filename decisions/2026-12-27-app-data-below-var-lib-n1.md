# Keep app data in /var/lib/n1/apps/<name>

Decision-maker: human

App data used to be in `/var/lib/<name>`, so an app couldn't be called `n1`, `docker` or anything else with a folder there. Below n1's own folder no name can clash, and the layout matches `/opt/n1/apps` and `/etc/n1/apps`. The cost: `/var/lib/n1` is no longer safe to delete, since it holds more than operation logs. The only app at the time, termin-checker, was moved by hand, so n1 has no migration code.
