install:
	cargo install --offline --locked --path .
publish:
	cargo publish --allow-dirty
