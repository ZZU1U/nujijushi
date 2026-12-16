# React Bits components

These controls are part of the [web interface](../../../../docs/using/admin-ui.md). They ship with nujijushi; users don't need to install them separately.

The TypeScript and plain CSS versions are from [React Bits](https://github.com/DavidHDev/react-bits/tree/8252a56864a29d98e990b88e7c45bb0ddb81a124/src/ts-default). The upstream license is bundled as [react-bits-LICENSE.txt](../../../public/assets/react-bits-LICENSE.txt).

Keep the upstream notice with these components. The project's [WTFPL](../../../../LICENSE) does not replace their license.

## Local adaptations

- [Spring Check](SpringCheck.tsx) uses a local check path.
- [Scrub Field](ScrubField.tsx) keeps native number entry and validation through the admin form.
- [Refine Frame](RefineFrame.tsx) uses the image already loaded by the gallery and signals when the sweep has settled.

The admin provides the theme, labels and browser preferences. See [development](../../../../docs/development/index.md) for build and browser checks.
