console.log('external script loaded');

function bump() {
  clicks += 1;
  render();
  console.log('increment ' + clicks);
  setTimeout(function() {
    document.getElementById('status').textContent = 'Updated by timer to ' + clicks;
  }, 0);
}
