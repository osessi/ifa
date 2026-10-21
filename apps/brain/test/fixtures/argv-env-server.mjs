// Test fixture standing in for a module server: prints its argv and the names of its
// environment variables on stdout, then the value of API_KEY on stderr (a leaky server).
process.stdout.write(JSON.stringify({ argv: process.argv, envNames: Object.keys(process.env) }) + '\n');
process.stderr.write(`debug: using key ${process.env.API_KEY}\n`);
