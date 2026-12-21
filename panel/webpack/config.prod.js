const { SubresourceIntegrityPlugin } = require('webpack-subresource-integrity');
const CopyWebpackPlugin = require('copy-webpack-plugin');
const config = require('./config');

delete config.devServer;

config.mode = 'production';
// No source maps in production: they bloat the deployed www and
// expose the full panel source. (config.deploy.js already forced
// this off; plain `npm run build` must not emit them either.)
config.devtool = false;

config.plugins.push(new CopyWebpackPlugin({
  patterns: [{
    from: './src/static',
    to: './',
  }],
}));

config.plugins.push(new SubresourceIntegrityPlugin({
  hashFuncNames: ['sha256', 'sha384'],
}));

// Bundle budget, enforced: hints are errors so CI/build fails
// instead of printing a warning nobody reads (the main bundle
// had already drifted past the old 500k warning line). Budget is
// the current main bundle (~501k) plus small headroom; raising
// it should be a deliberate decision, not drift.
config.performance = {
  hints: 'error',
  maxEntrypointSize: 515000,
  maxAssetSize: 515000,
};

module.exports = config;
