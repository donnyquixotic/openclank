## Summary

<!-- What changed and why. Name the requirement it maps to, or write "Closes #123". -->

## Validation

<!-- How you checked it: commands run, platforms covered, anything not covered. -->

- 
- 

## Checklist

- [ ] Ownership and borrowing are idiomatic; no needless clones or allocations
- [ ] Errors are typed and propagated; no `unwrap`, `expect` or `panic` outside tests
- [ ] Functions are cohesive and within the size limits
- [ ] Public items are documented; every comment says something the name and type do not
- [ ] Tests added or updated
- [ ] No new `expect` attribute without a reason

## Review

<!-- Keep the one line that applies; CONTRIBUTING says what each requires. -->

- Independent review: touches permissions, rules, the sandbox, secrets, shell or git execution, the session record, provider billing, or the release workflow
- Self-review: a feature, the interface, a skill, an adapter's happy path, catalog data, or a dependency update off those paths
- CI only: documentation or a chore
