const { program } = require('commander');
program.option('-v, --verbose', 'more output');
program.command('build <src> [out]').option('-m, --mode <mode>', 'mode', 'dev').requiredOption('--target <t>', 'target');
program.command('clean');
