# Developer cockpit — reviewed proposal v2

Four original 1440 × 900 SVG wireframes, generated from a shared shell, design tokens and sample request list. All names and metrics are illustrative. They are not production screenshots or implemented functionality.

- [Overview](01-overview.svg)
- [Models](02-models.svg)
- [Routing](03-routing.svg)
- [Traces](04-traces.svg)
- [Review and implementation contract](REVIEW-V2.md)

The desktop light-mode wireframes were rasterized locally and visually checked; the four uploaded SVG blob SHAs matched those rendered locally. This is not browser-level testing of the existing React implementation, dark mode, localization or mobile layouts.

All four pages use the same color palette, 208px sidebar, 64px header, 24px outer content margin, 16px inter-panel spacing, 8px radius, typography, vector icons, button treatments and semantic status palette. The generator is included as `generate-wireframes.js`; developers should reuse the existing React/Tailwind theme tokens rather than embed these static SVGs in the product.

```bash
node generate-wireframes.js
```

No application source, main branch, API schema or production configuration was modified.
