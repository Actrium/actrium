const vegaLoader = require('vega-loader');

async function rejectExternalResource() {
  throw new Error('Guest charts cannot load external resources.');
}

module.exports = {
  ...vegaLoader,
  loader(options) {
    return {
      ...vegaLoader.loader(options),
      load: rejectExternalResource,
      sanitize: rejectExternalResource,
    };
  },
};
