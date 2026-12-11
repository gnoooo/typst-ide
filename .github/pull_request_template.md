## What

<!-- What does this change, and why? Link the issue if there is one. -->

## How it was tested

<!-- The CI runs the tests, the linters and the dependency audits. Say what
you checked by hand in the app. -->

- [ ] Tried in the running app (`./manage.sh dev` or a build)
- [ ] System: <!-- Linux (distribution, X11 or Wayland), Windows, macOS -->
- [ ] Screenshots below if the interface changes

## Checklist

- [ ] Based on the `dev` branch, not `main`
- [ ] `./manage.sh check` and `./manage.sh test all` pass locally
- [ ] New or changed behaviour is covered by a test, or the PR says why not
- [ ] A line in `CHANGELOG.md` (section *Unreleased*) for anything a user notices
- [ ] Interface text added in both `frontend/src/i18n/en.json` and `fr.json`
- [ ] After a dependency change: `./manage.sh flatpak-sources` and `./manage.sh notices`
