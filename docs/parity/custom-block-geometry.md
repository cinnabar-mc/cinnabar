# Custom block geometry

Compare a version-matched retail client and Cinnabar on the same registry and resource pack, with both sequential and hashed runtime IDs.

- Give a cube different scale and rotation pivots. Compare its rendered corners, collision box and selection box. The transform applies scale, then X, Y and Z quarter turns, then translation.
- Inflate one bone and give a cube on that bone explicit zero inflation. Compare the bounds and UV rectangles.
- Rotate an asymmetric texture on two bones, with one named in `uv_lock`. Include a per-face UV rectangle with a zero dimension.
- Compare adjacent identical states, different permutations, different blocks sharing a culling layer, and an opaque neighbor. Rotate the block and compare the faces again.

Model compilation still has pack admission budgets. Built-in models, non-cube geometry and sixteen-way visual rotation need separate acceptance cases.
