import parameterDescriptions from './parameterDescriptions';

// Help texts are bundled with the panel (see parameterDescriptions.js).
// They used to be downloaded from the ASF wiki at runtime and cached in
// the browser; the loader keeps its old shape so the config views did
// not have to change.
export default async function loadParameterDescriptions() {
  return parameterDescriptions;
}
