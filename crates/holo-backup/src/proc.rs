use std::os::unix::process::CommandExt as _;
use std::process::Command;

use holo_config::Config;

pub(crate) fn docker(config: &Config) -> Command {
    let mut command = Command::new("docker");
    command.envs(config.exports()).process_group(0);
    command
}
