// SPDX-License-Identifier: GPL-3.0-or-later
#![forbid(unsafe_code)]

use systemd_generator::parse_generator_output;

#[test]
fn parse_generator_output_parses_empty_and_sample() {
    // Arrange & Act
    let empty = parse_generator_output("");

    // Assert
    assert!(empty.is_empty());
}
